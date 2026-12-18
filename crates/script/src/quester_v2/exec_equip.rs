//! Equipment, food supply, and `must_keep` inventory-juggle executor for Quester v2.

use super::emit::PendingEmit;
use super::exec::{idle, poll_acquire, start_acquire_run, StepCtx, StepExec, StepPoll};
use super::exec_approach::close_open_modal;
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
use crate::prep::gear::{plan_best_gear, GearPlan, GearRequest, GearWorld};
use crate::prep::juggle::{plan_juggle, JugglePlan, JugglePolicy};
use api::game_data::SelectedGameData;
use api::loadout::WornSlot;
use api::named_banks::NamedBankFacts;
use api::snapshot::{ItemView, SnapshotView};
use api::stock::Stock;
use std::sync::Arc;

const MAX_EQUIP_EMIT_RETRIES: u8 = 4;
const MAX_EQUIP_BANK_RETRIES: u8 = 3;

enum InFlightEquip {
    Wear(i32),
    Unequip(WornSlot),
}

pub struct EquipExec {
    pending_wear: Vec<i32>,
    pending_unequip: Vec<WornSlot>,
    locked_ids: Vec<i32>,
    must_deposit_forbidden: bool,
    deposit_capacity: Option<(Arc<[i32]>, u8)>,
    withdraw_queue: Vec<(i32, i32)>,
    active_acquire: Option<Box<AcquireRun>>,
    in_flight: Option<InFlightEquip>,
    emit_retries: u8,
    bank_retries: u8,
    emit: PendingEmit,
    last_send_tick: Option<u64>,
}

struct EquipBankPlan {
    withdraw_queue: Vec<(i32, i32)>,
    must_deposit_forbidden: bool,
    deposit_capacity: Option<EquipJugglePlan>,
}

struct EquipSupplyArgs {
    food_hp: Option<i32>,
    reserved_slots: Option<usize>,
    min_free_slots: Option<usize>,
    members: bool,
}

pub(super) fn start_bank_juggle_withdraw(
    item_id: i32,
    want_qty: i32,
    needed_slots: usize,
    tick: &NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Option<StepExec> {
    let snapshot = tick.cx.snapshot();
    let inv = snapshot.inventory()?;
    let free_slots = 28usize.saturating_sub(inv.value.len());
    if needed_slots == 0 || free_slots >= needed_slots {
        return None;
    }
    let req = GearRequest::default();
    let mut policy = build_juggle_policy(needed_slots, &req, &[], &ctx).with_must_keep(item_id);
    if let Some(coins_id) = resolve_item_id(ctx.selected, "coins") {
        policy = policy.with_must_keep(coins_id);
    }
    let keep: Arc<[i32]> = policy.must_keep.iter().copied().collect();
    let slots = u8::try_from(needed_slots.min(28)).unwrap_or(28);
    Some(StepExec::Equip(EquipExec {
        pending_wear: Vec::new(),
        pending_unequip: Vec::new(),
        locked_ids: Vec::new(),
        must_deposit_forbidden: false,
        deposit_capacity: Some((keep, slots)),
        withdraw_queue: vec![(item_id, want_qty)],
        active_acquire: None,
        in_flight: None,
        emit_retries: 0,
        bank_retries: 0,
        emit: PendingEmit::new(),
        last_send_tick: None,
    }))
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
        unequip_only,
        ..
    } = step
    else {
        return Ok(StepExec::Done);
    };
    let snapshot = tick.cx.snapshot();
    let stock = snapshot.stock();
    let members = snapshot.world().is_some_and(|w| w.value.members);
    let req = build_gear_request(*style, locked_slots, forbid_slots, ctx.selected);
    let gear = plan_gear_for_snapshot(&req, &snapshot, &stock, members, ctx.selected);
    let bank = if *unequip_only {
        EquipBankPlan {
            withdraw_queue: Vec::new(),
            must_deposit_forbidden: false,
            deposit_capacity: None,
        }
    } else {
        let supply = EquipSupplyArgs {
            food_hp: *food_hp,
            reserved_slots: *reserved_slots,
            min_free_slots: *min_free_slots,
            members,
        };
        plan_equip_bank(supply, &req, &gear, &ctx, &snapshot, &stock)?
    };
    Ok(StepExec::Equip(EquipExec {
        pending_wear: gear.wear,
        pending_unequip: gear.unequip,
        locked_ids: req.locked_slots.values().copied().collect(),
        must_deposit_forbidden: bank.must_deposit_forbidden,
        deposit_capacity: bank.deposit_capacity,
        withdraw_queue: bank.withdraw_queue,
        active_acquire: None,
        in_flight: None,
        emit_retries: 0,
        bank_retries: 0,
        emit: PendingEmit::new(),
        last_send_tick: None,
    }))
}

fn plan_equip_bank(
    supply: EquipSupplyArgs,
    req: &GearRequest,
    gear: &GearPlan,
    ctx: &StepCtx<'_>,
    snapshot: &SnapshotView<'_>,
    stock: &Stock<'_>,
) -> Result<EquipBankPlan, ActionError> {
    let withdraw_queue = build_withdraw_queue(
        supply.food_hp,
        supply.reserved_slots,
        &gear.withdraw,
        stock,
        ctx.selected,
        supply.members,
    );
    let needed_slots = needed_free_slots(supply.min_free_slots, &withdraw_queue, ctx.selected);
    let must_deposit_forbidden =
        has_forbidden_carried(snapshot, ctx.selected, req, gear.unequip.len());
    let deposit_capacity = plan_equip_juggle(needed_slots, req, gear, ctx, snapshot, stock)?;
    Ok(EquipBankPlan {
        withdraw_queue,
        must_deposit_forbidden,
        deposit_capacity,
    })
}

fn plan_gear_for_snapshot(
    req: &crate::prep::gear::GearRequest,
    snapshot: &SnapshotView<'_>,
    stock: &Stock<'_>,
    members: bool,
    selected: &SelectedGameData,
) -> crate::prep::gear::GearPlan {
    let stats = snapshot.stats().map_or(&[][..], |s| s.value);
    let quests = crate::acquire::dag::SnapshotQuests {
        data: Some(selected),
        statuses: snapshot.quest_statuses().map(|r| r.value),
    };
    plan_best_gear(
        req,
        stock,
        GearWorld {
            data: selected,
            stats,
            quests: Some(&quests),
            members,
        },
    )
}

fn build_withdraw_queue(
    food_hp: Option<i32>,
    reserved_slots: Option<usize>,
    gear_withdraw: &[(i32, i32)],
    stock: &Stock<'_>,
    selected: &SelectedGameData,
    members: bool,
) -> Vec<(i32, i32)> {
    let mut withdraw_queue = Vec::new();
    if let Some(hp) = food_hp.filter(|v| *v > 0) {
        let food = plan_food_supply(
            FoodRequest::for_hp(hp, reserved_slots.unwrap_or(10)),
            stock,
            selected,
            members,
        );
        withdraw_queue.extend(food.withdraw);
    }
    withdraw_queue.extend(gear_withdraw.iter().copied());
    withdraw_queue
}

fn needed_free_slots(
    explicit_min: Option<usize>,
    withdraw_queue: &[(i32, i32)],
    selected: &SelectedGameData,
) -> Option<usize> {
    let mut need = explicit_min.unwrap_or(0);
    let mut withdraw_slots = 0usize;
    for &(id, qty) in withdraw_queue {
        let stackable = selected.item_by_id(id).is_some_and(|item| item.stackable);
        withdraw_slots += if stackable { 1 } else { qty.max(1) as usize };
    }
    if withdraw_slots > 0 {
        need = need.max(withdraw_slots.min(20));
    }
    (need > 0).then_some(need)
}

type EquipJugglePlan = (Arc<[i32]>, u8);

fn item_is_forbidden(selected: &SelectedGameData, id: i32, req: &GearRequest) -> bool {
    if req.forbid_slots.is_empty() {
        return false;
    }
    let Some(item) = selected.item_by_id(id) else {
        return false;
    };
    let Some(slot) = crate::prep::gear::slot_from_wearpos(item.wear_position) else {
        return false;
    };
    req.forbid_slots.contains(&slot)
}

fn has_forbidden_carried(
    snapshot: &SnapshotView<'_>,
    selected: &SelectedGameData,
    req: &GearRequest,
    unequip_count: usize,
) -> bool {
    if req.forbid_slots.is_empty() {
        return false;
    }
    if unequip_count > 0 {
        return true;
    }
    let Some(inv) = snapshot.inventory() else {
        return false;
    };
    for row in inv.value {
        if item_is_forbidden(selected, row.def.id, req) {
            return true;
        }
    }
    false
}

fn build_juggle_policy(
    want_free: usize,
    req: &GearRequest,
    wear_ids: &[i32],
    ctx: &StepCtx<'_>,
) -> JugglePolicy {
    let mut policy = JugglePolicy::default().with_min_free(want_free);
    for raw in ctx.must_keep {
        if let Some(id) = resolve_item_id(ctx.selected, raw) {
            if !item_is_forbidden(ctx.selected, id, req) {
                policy = policy.with_must_keep(id);
            }
        }
    }
    if req.forbid_slots.len() < 10 {
        for item_req in ctx.quest_items {
            if let Some(id) = resolve_item_id(ctx.selected, &item_req.item) {
                if !item_is_forbidden(ctx.selected, id, req) {
                    policy = policy.with_must_keep(id);
                }
            }
        }
    }
    for &id in wear_ids {
        policy = policy.with_must_keep(id);
    }
    policy
}

fn plan_equip_juggle(
    min_free: Option<usize>,
    req: &GearRequest,
    gear: &GearPlan,
    ctx: &StepCtx<'_>,
    snapshot: &SnapshotView<'_>,
    stock: &Stock<'_>,
) -> Result<Option<EquipJugglePlan>, ActionError> {
    let unequip_count = gear.unequip.len();
    let carried_forbidden = has_forbidden_carried(snapshot, ctx.selected, req, unequip_count);
    let want_free = if carried_forbidden {
        28
    } else if let Some(n) = min_free.filter(|&n| n > 0) {
        n
    } else {
        return Ok(None);
    };
    let policy = build_juggle_policy(want_free, req, &gear.wear, ctx);
    let keep: Arc<[i32]> = policy.must_keep.iter().copied().collect();
    if carried_forbidden {
        return Ok(Some((keep, 28)));
    }
    let slots = u8::try_from(want_free).unwrap_or(28);
    if unequip_count > 0 {
        let inv_used = snapshot.inventory().map_or(0, |inv| inv.value.len());
        if 28usize.saturating_sub(inv_used + unequip_count) < want_free {
            return Ok(Some((keep, slots)));
        }
    }
    match plan_juggle(&policy, stock, ctx.selected) {
        JugglePlan::Ready => Ok(None),
        JugglePlan::BankTransfer { deposit, .. } if !deposit.is_empty() => Ok(Some((keep, slots))),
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
        if tick.cx.snapshot().inventory().is_none() {
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let busy_local = self.has_local_equipment_step(&tick.cx.snapshot())
            && (close_open_modal(&mut self.emit, tick.actions, &mut tick.cx)
                || self.try_local_equipment_step(tick, now));
        let settling_for_bank = self
            .last_send_tick
            .is_some_and(|sent| now.saturating_sub(sent) < 2);
        if busy_local
            || settling_for_bank
            || self.begin_next_bank_step(tick, selected, banks, walk_opts)?
        {
            return Ok(idle());
        }
        if self
            .last_send_tick
            .is_some_and(|sent| now.saturating_sub(sent) < 4)
        {
            return Ok(idle());
        }
        self.finish_or_block(&tick.cx.snapshot(), selected)
    }

    fn poll_in_flight(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        if self.emit.busy() {
            if let Some(accepted) = self.emit.poll(tick.actions, &mut tick.cx) {
                self.finish_emit(accepted)?;
            }
            return Ok(true);
        }
        if let Some(run) = self.active_acquire.as_mut() {
            match poll_acquire(run, tick) {
                Ok(StepPoll::Done) => {
                    self.active_acquire = None;
                    self.bank_retries = 0;
                }
                Ok(StepPoll::Working { .. }) => {}
                Err(err) => {
                    self.active_acquire = None;
                    self.handle_bank_error(err, &tick.cx.snapshot())?;
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn finish_emit(&mut self, accepted: bool) -> Result<(), ActionError> {
        let Some(item) = self.in_flight.take() else {
            return Ok(());
        };
        if accepted {
            self.emit_retries = 0;
            return Ok(());
        }
        self.emit_retries = self.emit_retries.saturating_add(1);
        if self.emit_retries > MAX_EQUIP_EMIT_RETRIES {
            return Err(ActionError::Blocked(Arc::from(
                "equip/unequip action repeatedly rejected",
            )));
        }
        match item {
            InFlightEquip::Wear(id) => self.pending_wear.push(id),
            InFlightEquip::Unequip(slot) => self.pending_unequip.push(slot),
        }
        Ok(())
    }

    fn try_local_equipment_step(&mut self, tick: &mut NativeTick<'_>, now: u64) -> bool {
        if let Some(slot) = self.pending_unequip.last().copied() {
            if self.last_send_tick != Some(now) {
                self.pending_unequip.pop();
                if let Some(req) = find_unequip_req(&tick.cx.snapshot(), slot) {
                    if self.emit.send(tick.actions, &mut tick.cx, req) {
                        self.last_send_tick = Some(now);
                        self.in_flight = Some(InFlightEquip::Unequip(slot));
                    } else {
                        self.pending_unequip.push(slot);
                    }
                }
            }
            return true;
        }
        if self.has_carried_wear(&tick.cx.snapshot()) {
            if self.last_send_tick != Some(now) {
                self.try_wear_carried(tick, now);
            }
            return true;
        }
        false
    }

    fn has_local_equipment_step(&self, snapshot: &SnapshotView<'_>) -> bool {
        !self.pending_unequip.is_empty() || self.has_carried_wear(snapshot)
    }

    fn handle_bank_error(
        &mut self,
        err: ActionError,
        snapshot: &SnapshotView<'_>,
    ) -> Result<(), ActionError> {
        let msg = err.to_string();
        if msg.contains("no eligible bank")
            && !self.must_deposit_forbidden
            && self.all_locked_available(snapshot)
        {
            self.deposit_capacity = None;
            self.withdraw_queue.clear();
            return Ok(());
        }
        if msg.contains("bank item table unavailable") {
            self.bank_retries = self.bank_retries.saturating_add(1);
            if self.bank_retries <= MAX_EQUIP_BANK_RETRIES {
                return Ok(());
            }
        }
        Err(err)
    }

    fn all_locked_available(&self, snapshot: &SnapshotView<'_>) -> bool {
        let stock = snapshot.stock();
        self.locked_ids
            .iter()
            .all(|&id| stock.carried(id).unwrap_or(0) > 0)
    }

    fn begin_next_bank_step(
        &mut self,
        tick: &NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<bool, ActionError> {
        if let Some((keep, slots)) = self.deposit_capacity.take() {
            if let Err(err) =
                self.begin_deposit_capacity(keep, slots, tick, selected, banks, walk_opts)
            {
                self.handle_bank_error(err, &tick.cx.snapshot())?;
                return Ok(false);
            }
            return Ok(true);
        }
        if let Some((id, qty)) = self.withdraw_queue.pop() {
            if let Err(err) = self.begin_withdraw(id, qty, tick, selected, banks, walk_opts) {
                self.handle_bank_error(err, &tick.cx.snapshot())?;
                return Ok(false);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn finish_or_block(
        &self,
        snapshot: &SnapshotView<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        for &id in &self.locked_ids {
            if !worn_matches_item(snapshot, selected, id) {
                let name = item_query_key(selected, id);
                return Err(ActionError::Blocked(Arc::from(format!(
                    "required locked gear `{name}` could not be equipped"
                ))));
            }
        }
        Ok(StepPoll::Done)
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
                self.in_flight = Some(InFlightEquip::Wear(id));
            } else {
                self.pending_wear.push(id);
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
                required: false,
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
        match crate::acquire::plan::plan(&req, &stock, world) {
            Ok(AcquireVerdict::Plan(plan)) => {
                self.active_acquire = Some(Box::new(AcquireRun::new(req, plan, banks, &tick.cx)));
                Ok(())
            }
            Ok(AcquireVerdict::Satisfied) => Ok(()),
            Ok(AcquireVerdict::Blocked(block)) => Err(ActionError::Blocked(Arc::from(format!(
                "equip deposit blocked: {}",
                block.message
            )))),
            Err(err) => Err(ActionError::Blocked(Arc::from(format!(
                "equip deposit failed: {err}"
            )))),
        }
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
        let key = item_query_key(selected, id);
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
            if self.locked_ids.contains(&id) {
                return Err(ActionError::Blocked(Arc::from(format!(
                    "no free inventory slot to withdraw locked gear `{key}`"
                ))));
            }
            return Ok(());
        }
        let args = AcquireSeatArgs {
            item: key,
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
}

fn item_query_key(selected: &SelectedGameData, id: i32) -> String {
    if let Some(row) = selected.item_by_id(id) {
        if let Some(alias) = row.alias.as_ref() {
            return alias.clone();
        }
        if let Some(name) = row.name.as_ref() {
            return name.clone();
        }
    }
    format!("item_{id}")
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

fn worn_matches_item(snapshot: &SnapshotView<'_>, selected: &SelectedGameData, id: i32) -> bool {
    if snapshot.stock().worn(id).unwrap_or(0) > 0 {
        return true;
    }
    let Some(want_name) = selected.item_by_id(id).and_then(|row| row.name.as_deref()) else {
        return false;
    };
    let Some(eq) = snapshot.equipment() else {
        return false;
    };
    for row in eq.value {
        if row.count > 0
            && row
                .def
                .name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(want_name))
        {
            return true;
        }
    }
    false
}
