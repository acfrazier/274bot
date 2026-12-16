//! Slot-owned `NativeKind::Acquire` seat runner driving [`AcquireRun`] for
//! host-generic `api.acquire` and `api.can_acquire` calls.

use super::*;
use crate::acquire::run::AcquireRun;
use crate::acquire::seat::{
    dry_run_receipt, evaluate_seat_plan, AcquireSeatArgs, AcquireSeatReceipt,
};
use crate::acquire::{AcquireOutcome, AcquireVerdict, OpenGate};
use crate::native::{ActionError, NativeActions, NativeTick};
use api::game_data::SelectedGameData;
use api::named_banks::NamedBankFacts;
use api::script_contract::AuthorityStatus;
use api::selected::{ClientRevision, RunKey};
use std::sync::Arc;
use std::task::Poll;

struct AcquireRunState {
    id: RequestId,
    run: RunKey,
    revision: ClientRevision,
    args: AcquireSeatArgs,
    selected: Arc<SelectedGameData>,
    banks: Arc<NamedBankFacts>,
    item_id: Option<i32>,
    runner: Option<Box<AcquireRun>>,
}

#[derive(Default)]
pub(super) struct AcquireSeat {
    active: Option<Box<AcquireRunState>>,
    values: Vec<(RequestId, Vec<u8>)>,
}

impl AcquireSeat {
    pub(super) fn active_owner(&self) -> Option<RequestId> {
        self.active.as_ref().map(|run| run.id)
    }

    pub(super) fn result_values<'a>(
        &'a self,
        results: &[crate::native::seat::SeatResult],
        out: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        let mut count = 0;
        for (id, bytes) in &self.values {
            if count >= out.len() {
                break;
            }
            if results.iter().any(|row| row.id == *id) {
                out[count] = crate::native::seat_rows::SeatResultValue {
                    id: *id,
                    value: bytes.as_slice(),
                };
                count += 1;
            }
        }
        count
    }

    fn retain_live(&mut self, seat: &GameplaySeat<SeatEffect>) {
        if let Some(active) = self.active.as_ref() {
            if seat.lookup(active.id) != AuthorityStatus::Live {
                self.active = None;
            }
        }
        let results = seat.results();
        self.values.retain(|(id, _)| has_result(results, *id));
    }
}

fn has_result(results: &[crate::native::seat::SeatResult], id: RequestId) -> bool {
    results.iter().any(|row| row.id == id)
}

struct AcquireOutput<'a>(&'a mut Vec<String>);

impl crate::native::NativeOutput for AcquireOutput<'_> {
    fn status(&mut self, _status: crate::native::ScriptStatus) {}
    fn paint(&mut self, _frame: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _level: api::hostlog::Level, message: &str) {
        self.0.push(message.to_owned());
    }
    fn settings_applied(&mut self, _revision: u64) {}
}

impl SlotScript {
    pub(super) fn acquire_runtime_boundary(&mut self) {
        if let Some(seat) = self.acquire.as_mut() {
            seat.active = None;
            seat.values.clear();
        }
    }

    pub(super) fn acquire_session_boundary(&mut self, reconnect: bool) {
        if !reconnect {
            self.acquire_runtime_boundary();
            return;
        }
        let next_run = self.seat.as_ref().map(|seat| seat.run());
        if let Some(active) = self.acquire.as_mut().and_then(|s| s.active.as_mut()) {
            if let Some(run) = next_run {
                active.run = run;
            }
            active.runner = None;
        }
    }

    pub(super) fn start_acquire(&mut self, id: RequestId, args: AcquireSeatArgs) {
        match self.admit_acquire(id, args) {
            Ok(run) => {
                self.acquire
                    .get_or_insert_with(|| Box::new(AcquireSeat::default()))
                    .active = Some(run);
            }
            Err(receipt) => self.finish_acquire(id, receipt),
        }
    }

    fn admit_acquire(
        &mut self,
        id: RequestId,
        args: AcquireSeatArgs,
    ) -> Result<Box<AcquireRunState>, AcquireSeatReceipt> {
        if !self.surface_active() {
            return Err(AcquireSeatReceipt::refused(
                "the slot has no running script surface",
            ));
        }
        if args.qty < 1 {
            return Err(AcquireSeatReceipt::refused("quantity must be at least 1"));
        }
        let surface_start = self
            .surface_start
            .as_ref()
            .ok_or_else(|| AcquireSeatReceipt::refused("the run has no surface identity"))?;
        let selected = surface_start
            .game_data
            .clone()
            .ok_or_else(|| AcquireSeatReceipt::refused("the run has no selected game data"))?;
        let revision = compiled::selected_revision(&selected)
            .map_err(|_| AcquireSeatReceipt::refused("unsupported revision"))?;
        let banks = Arc::clone(&surface_start.named_banks);
        let run = self
            .seat
            .as_ref()
            .ok_or_else(|| AcquireSeatReceipt::refused("the slot has no active seat"))?
            .run();
        if self.active_acquire_live() {
            return Err(AcquireSeatReceipt::refused(
                "another acquire request is live",
            ));
        }
        if let Some(seat) = self.acquire.as_mut() {
            seat.active = None;
        }
        Ok(Box::new(AcquireRunState {
            id,
            run,
            revision,
            args,
            selected,
            banks,
            item_id: None,
            runner: None,
        }))
    }

    fn active_acquire_live(&self) -> bool {
        let Some(active_id) = self
            .acquire
            .as_ref()
            .and_then(|seat| seat.active.as_ref())
            .map(|active| active.id)
        else {
            return false;
        };
        self.seat
            .as_ref()
            .is_some_and(|seat| seat.lookup(active_id) == AuthorityStatus::Live)
    }

    fn finish_acquire(&mut self, id: RequestId, receipt: AcquireSeatReceipt) {
        let mut seat = self
            .acquire
            .take()
            .unwrap_or_else(|| Box::new(AcquireSeat::default()));
        self.complete_acquire(&mut seat, id, receipt);
        self.acquire = Some(seat);
    }

    fn complete_acquire(
        &mut self,
        acquire: &mut AcquireSeat,
        id: RequestId,
        receipt: AcquireSeatReceipt,
    ) {
        let value = serde_json::json!(receipt);
        let bytes = match crate::channel::encode(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.pending_logs
                    .push(format!("Acquire result encoding failed: {error}"));
                if let Some(seat) = self.seat.as_deref_mut() {
                    let _ = seat.complete(id, true);
                }
                return;
            }
        };
        if let Some(Ok(())) = self
            .seat
            .as_deref_mut()
            .map(|seat| seat.complete(id, false))
        {
            acquire.values.push((id, bytes));
        }
    }

    pub(super) fn tick_acquire(&mut self, ctx: &mut ScriptCtx<'_>) {
        let Some(mut acquire) = self.acquire.take() else {
            return;
        };
        if let Some(seat) = self.seat.as_ref() {
            acquire.retain_live(seat);
        } else {
            acquire.active = None;
            acquire.values.clear();
        }
        let Some(mut run) = acquire.active.take() else {
            self.acquire = Some(acquire);
            return;
        };
        if !self.dispatch_open() || ctx.compiled.hold {
            acquire.active = Some(run);
            self.acquire = Some(acquire);
            return;
        }
        match self.drive_acquire(ctx, &mut run) {
            Some(receipt) => self.complete_acquire(&mut acquire, run.id, receipt),
            None => acquire.active = Some(run),
        }
        self.acquire = Some(acquire);
    }

    fn drive_acquire(
        &mut self,
        ctx: &ScriptCtx<'_>,
        run: &mut AcquireRunState,
    ) -> Option<AcquireSeatReceipt> {
        let retained = self
            .retained
            .get_or_insert_with(|| Arc::new(std::sync::Mutex::new(RetainedMemory::default())));
        let mut retained = retained
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut actions = NativeActions { _private: () };
        let mut output = AcquireOutput(&mut self.pending_logs);
        let cx = compiled::frame_context(
            ctx,
            run.run,
            run.revision,
            &mut retained,
            &mut self.native_runtime,
        );
        if run.runner.is_none() {
            if let Some(receipt) = init_acquire_runner(run, &cx) {
                return Some(receipt);
            }
        }
        let mut tick = NativeTick {
            actions: &mut actions,
            cx,
            output: &mut output,
            pairs: None,
            state: None,
            service_authority: None,
            prompt_port: None,
            walk_danger: ctx.compiled.walk_danger,
            pvp_globals: ctx.compiled.pvp_globals,
            frame: crate::native::HostFrame {
                here: ctx.here,
                snapshot: ctx.snapshot,
                obj_names: ctx.obj_names,
                compiled: crate::CompiledTick {
                    selected: Some(&run.selected),
                    reach: ctx.compiled.reach,
                    reach_flood: ctx.compiled.reach_flood,
                    bank_memory: ctx.compiled.bank_memory,
                    bank_preferences: ctx.compiled.bank_preferences,
                    condition: ctx.compiled.condition,
                    poison_unknown_pulse: ctx.compiled.poison_unknown_pulse,
                    cure_poison: ctx.compiled.cure_poison,
                    world_members: ctx.compiled.world_members,
                    ..crate::CompiledTick::default()
                },
            },
        };
        let runner = run.runner.as_mut()?;
        poll_acquire_runner(runner, run.item_id.unwrap_or(0), &mut tick)
    }
}

fn init_acquire_runner(
    run: &mut AcquireRunState,
    cx: &crate::native::ActionContext<'_>,
) -> Option<AcquireSeatReceipt> {
    let (evaluated, snapshot) = evaluate_seat_plan(&run.args, &run.selected, cx);
    let (item_id, request, verdict) = match evaluated {
        Ok(parts) => parts,
        Err(reason) => return Some(AcquireSeatReceipt::refused(reason)),
    };
    run.item_id = Some(item_id);
    let stock = snapshot.stock();
    if run.args.dry_run {
        return Some(dry_run_receipt(item_id, verdict, &stock));
    }
    match verdict {
        AcquireVerdict::Satisfied => Some(AcquireSeatReceipt::satisfied(
            stock.held(item_id).unwrap_or(0),
        )),
        AcquireVerdict::Blocked(block) => Some(AcquireSeatReceipt::refused(format!(
            "{}: {}",
            block.code(),
            block.message
        ))),
        AcquireVerdict::Plan(plan) => {
            let runner = AcquireRun::new(request, plan, &run.banks, cx);
            run.runner = Some(Box::new(runner));
            None
        }
    }
}

fn poll_acquire_runner(
    runner: &mut AcquireRun,
    item_id: i32,
    tick: &mut NativeTick<'_>,
) -> Option<AcquireSeatReceipt> {
    match runner.poll(tick, OpenGate::Open) {
        Poll::Pending => None,
        Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
            let held = tick.cx.snapshot().stock().held(item_id).unwrap_or(0);
            Some(AcquireSeatReceipt {
                ok: receipt.complete,
                complete: receipt.complete,
                status: if receipt.complete {
                    "done".to_owned()
                } else {
                    "partial".to_owned()
                },
                held,
                bought: receipt.bought,
                deposited: receipt.deposited,
                steps: 0,
                coins: 0,
                trips: 0,
                reason: None,
            })
        }
        Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Some(AcquireSeatReceipt::refused(
            "child-recipe acquisition is unavailable from api.acquire",
        )),
        Poll::Ready(Err(ActionError::Blocked(msg))) => {
            Some(AcquireSeatReceipt::refused(msg.as_ref()))
        }
        Poll::Ready(Err(err)) => Some(AcquireSeatReceipt::refused(err.to_string())),
    }
}
