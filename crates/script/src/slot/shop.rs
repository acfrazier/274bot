//! Slot-owned Shop seat runner. `Shop.buyById` presses Buy on the shop the
//! script opened; a keeper purchase hands the named keeper and item to the
//! acquisition [`AcquireBuy`] machine. The seat family carries only typed
//! input and receives the native machine's observed purchase.
use super::*;
use crate::acquire::buy::BuyMachine as AcquireBuy;
use crate::native::request::NativeKind;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, NativeMachine};
use crate::native_shop::{BuyMachine, BuyRequest, KeeperBuyReceipt, KeeperPlan, ShopSeatArgs};
use api::script_contract::AuthorityStatus;
use api::selected::{ClientRevision, RunKey};
use std::task::Poll;

/// What the run drives, with its machine handle.
enum ShopPlan {
    ById {
        request: BuyRequest,
        handle: Option<ActionHandle<BuyMachine>>,
    },
    /// Boxed: the acquisition machine is far larger than the by-id one.
    Keeper(Box<KeeperRun>),
}

struct KeeperRun {
    plan: KeeperPlan,
    handle: Option<ActionHandle<AcquireBuy>>,
}

struct ShopRun {
    id: RequestId,
    run: RunKey,
    revision: ClientRevision,
    plan: ShopPlan,
    needs_resume: bool,
}

/// What a finished shop request publishes.
enum ShopOutcome {
    /// The units `Shop.buyById` bought.
    Bought(i32),
    Receipt(KeeperBuyReceipt),
}

/// Where a shop run's native action stands after this frame's start or resume.
enum ShopGate {
    /// The handle is in place, so this frame polls it.
    Ready,
    /// The action cannot start or resume this frame, so the run waits.
    Hold,
    /// The action failed, and the run completes with this error.
    Finish(ActionError),
}

/// Start or resume one machine for this frame. `request` builds its arguments
/// from the frame, or `None` while they are not observable yet.
fn advance_shop<M: NativeMachine>(
    actions: &mut NativeActions,
    handle: &mut Option<ActionHandle<M>>,
    needs_resume: &mut bool,
    request: impl FnOnce(&ActionContext<'_>) -> Option<M::Args>,
    cx: &mut ActionContext<'_>,
) -> ShopGate {
    if *needs_resume {
        match handle.as_mut() {
            Some(handle) => match actions.resume_kept(NativeKind::Shop, handle, cx) {
                Ok(()) => *needs_resume = false,
                Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                    return ShopGate::Hold;
                }
                Err(error) => return ShopGate::Finish(error),
            },
            None => *needs_resume = false,
        }
    }
    if handle.is_none() {
        let Some(args) = request(cx) else {
            return ShopGate::Hold;
        };
        match actions.begin::<M>(args, cx) {
            Ok(begun) => *handle = Some(begun),
            Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                return ShopGate::Hold;
            }
            Err(error) => return ShopGate::Finish(error),
        }
    }
    ShopGate::Ready
}

/// Advance one machine a frame. `Some` is its terminal result.
fn step_shop<M: NativeMachine>(
    actions: &mut NativeActions,
    handle: &mut Option<ActionHandle<M>>,
    needs_resume: &mut bool,
    request: impl FnOnce(&ActionContext<'_>) -> Option<M::Args>,
    cx: &mut ActionContext<'_>,
) -> Option<Result<M::Output, ActionError>> {
    match advance_shop(actions, handle, needs_resume, request, cx) {
        ShopGate::Hold => None,
        ShopGate::Finish(error) => Some(Err(error)),
        ShopGate::Ready => match handle.as_ref() {
            Some(handle) => match actions.poll(handle, cx) {
                Poll::Ready(result) => Some(result),
                Poll::Pending => None,
            },
            None => None,
        },
    }
}

/// What a refused request publishes: the by-id count is zero, a keeper
/// purchase names why.
fn refusal_outcome(args: &ShopSeatArgs, reason: &str) -> ShopOutcome {
    match args {
        ShopSeatArgs::ById(_) => ShopOutcome::Bought(0),
        ShopSeatArgs::BuyFromKeeper { .. } => {
            ShopOutcome::Receipt(KeeperBuyReceipt::refused(reason))
        }
    }
}

/// The run a request drives, its names resolved against the run's content.
fn shop_plan(
    args: &ShopSeatArgs,
    selected: &api::game_data::SelectedGameData,
) -> Result<ShopPlan, &'static str> {
    Ok(match args {
        ShopSeatArgs::ById(by_id) => ShopPlan::ById {
            request: BuyRequest {
                item_id: by_id
                    .exact_item_id()
                    .ok_or("the item id is not an exact integer")?,
                quantity: by_id.quantity,
            },
            handle: None,
        },
        ShopSeatArgs::BuyFromKeeper {
            keeper,
            item_name,
            quantity,
        } => ShopPlan::Keeper(Box::new(KeeperRun {
            plan: KeeperPlan::resolve(selected, keeper, item_name, *quantity)?,
            handle: None,
        })),
    })
}

/// The keeper request for this frame: the item's held count on top of which
/// `quantity` more are asked of the keeper type visible nearest the player.
/// `None` while the held count is not observable, or when it overflows.
fn keeper_request(
    plan: &KeeperPlan,
    cx: &ActionContext<'_>,
) -> Option<crate::acquire::buy::BuyRequest> {
    let snapshot = cx.snapshot();
    let held = snapshot.stock().held(plan.item_id())?;
    let here = snapshot
        .local_player()
        .map(|player| player.value.player.network);
    let scene = snapshot
        .npcs()
        .into_iter()
        .flat_map(|npcs| npcs.value.iter())
        .map(|npc| (npc.r#type, npc.network));
    plan.request(held, plan.scene_npc_id(here, scene))
}

/// Drive a keeper purchase one frame. A held count that cannot take the
/// quantity finishes as a refusal; one not observable yet only waits.
fn drive_keeper(
    actions: &mut NativeActions,
    keeper: &mut KeeperRun,
    needs_resume: &mut bool,
    cx: &mut ActionContext<'_>,
) -> Option<ShopOutcome> {
    let KeeperRun { plan, handle } = keeper;
    let stock_seen = cx.snapshot().stock().held(plan.item_id()).is_some();
    if handle.is_none() && stock_seen && keeper_request(plan, cx).is_none() {
        return Some(ShopOutcome::Receipt(KeeperBuyReceipt::refused(
            "held count plus quantity is too large",
        )));
    }
    let request = |cx: &ActionContext<'_>| keeper_request(plan, cx);
    let result = step_shop(actions, handle, needs_resume, request, cx)?;
    Some(ShopOutcome::Receipt(match result {
        Ok(receipt) => KeeperBuyReceipt::from_machine(&receipt),
        Err(error) => KeeperBuyReceipt::refused(error.to_string()),
    }))
}

#[derive(Default)]
pub(super) struct ShopSeat {
    active: Option<Box<ShopRun>>,
    values: Vec<(RequestId, Vec<u8>)>,
}

/// Whether `results` holds a successful terminal for the request `id`.
fn done_result(results: &[crate::native::seat::SeatResult], id: RequestId) -> bool {
    results.iter().any(|result| {
        result.id == id && matches!(result.outcome, crate::native::seat::SeatTerminal::Done)
    })
}

impl ShopSeat {
    fn retain_live(&mut self, seat: &GameplaySeat<SeatEffect>) {
        if self
            .active
            .as_ref()
            .is_some_and(|run| seat.lookup(run.id) != AuthorityStatus::Live)
        {
            self.active = None;
        }
        self.values
            .retain(|(id, _)| done_result(seat.results(), *id));
    }

    fn clear_work(&mut self) {
        self.active = None;
        self.values.clear();
    }

    pub(super) fn result_values<'a>(
        &'a self,
        results: &[crate::native::seat::SeatResult],
        output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        let mut written = 0;
        for (id, value) in &self.values {
            if !done_result(results, *id) {
                continue;
            }
            let Some(out) = output.get_mut(written) else {
                break;
            };
            *out = crate::native::seat_rows::SeatResultValue { id: *id, value };
            written += 1;
        }
        written
    }
}

impl SlotScript {
    pub(super) fn shop_runtime_boundary(&mut self) {
        if let Some(shop) = self.shop.as_mut() {
            shop.clear_work();
        }
    }

    pub(super) fn shop_session_boundary(&mut self, reconnect: bool) {
        if !reconnect {
            self.shop_runtime_boundary();
        }
    }

    pub(super) fn start_shop(&mut self, id: RequestId, args: ShopSeatArgs) {
        match self.admit_shop(id, &args) {
            Ok(run) => {
                self.shop
                    .get_or_insert_with(|| Box::new(ShopSeat::default()))
                    .active = Some(run);
            }
            Err(refusal) => self.finish_shop(id, refusal),
        }
    }

    /// Admit a shop request as the slot's active run. A refusal changes no
    /// run state and carries what the request publishes instead.
    fn admit_shop(
        &mut self,
        id: RequestId,
        args: &ShopSeatArgs,
    ) -> Result<Box<ShopRun>, ShopOutcome> {
        let refuse = |reason: &str| refusal_outcome(args, reason);
        if !self.surface_active() {
            return Err(refuse("the slot has no running script surface"));
        }
        let selected = self
            .surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.clone())
            .ok_or_else(|| refuse("the run has no selected game data"))?;
        let plan = shop_plan(args, &selected).map_err(refuse)?;
        let revision =
            compiled::selected_revision(&selected).map_err(|_| refuse("unsupported revision"))?;
        let generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1)
            .ok_or_else(|| refuse("the run generation is exhausted"))?;
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self
                .seat
                .as_ref()
                .map_or(self.work_epoch, |seat| seat.run().session),
        };
        if self.active_shop_live() {
            return Err(refuse("another shop request is live"));
        }
        if let Some(shop) = self.shop.as_mut() {
            shop.active = None;
        }
        self.control_generation = generation;
        Ok(Box::new(ShopRun {
            id,
            run,
            revision,
            plan,
            needs_resume: false,
        }))
    }

    /// Whether the slot's active shop run belongs to a seat request that is still live.
    fn active_shop_live(&self) -> bool {
        let Some(active_id) = self
            .shop
            .as_ref()
            .and_then(|shop| shop.active.as_ref())
            .map(|active| active.id)
        else {
            return false;
        };
        self.seat
            .as_ref()
            .is_some_and(|seat| seat.lookup(active_id) == AuthorityStatus::Live)
    }

    fn finish_shop(&mut self, id: RequestId, outcome: ShopOutcome) {
        let mut shop = self
            .shop
            .take()
            .unwrap_or_else(|| Box::new(ShopSeat::default()));
        self.complete_shop(&mut shop, id, outcome);
        self.shop = Some(shop);
    }

    fn complete_shop(&mut self, shop: &mut ShopSeat, id: RequestId, outcome: ShopOutcome) {
        let value = match outcome {
            ShopOutcome::Bought(bought) => serde_json::Value::from(bought),
            ShopOutcome::Receipt(receipt) => serde_json::json!(receipt),
        };
        let bytes = match crate::channel::encode(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.pending_logs
                    .push(format!("Shop result encoding failed: {error}"));
                if let Some(seat) = self.seat.as_deref_mut() {
                    if let Err(error) = seat.complete(id, true) {
                        self.pending_logs
                            .push(format!("Shop failure terminal failed: {error:?}"));
                    }
                }
                return;
            }
        };
        let completion = self
            .seat
            .as_deref_mut()
            .map(|seat| seat.complete(id, false));
        match completion {
            Some(Ok(())) => shop.values.push((id, bytes)),
            Some(Err(error)) => self
                .pending_logs
                .push(format!("Shop terminal refused: {error:?}")),
            None => {}
        }
    }

    pub(super) fn tick_shop(&mut self, ctx: &mut ScriptCtx<'_>) {
        let Some(mut shop) = self.shop.take() else {
            return;
        };
        if let Some(seat) = self.seat.as_ref() {
            shop.retain_live(seat);
        } else {
            shop.active = None;
            shop.values.clear();
        }
        let Some(mut run) = shop.active.take() else {
            self.shop = Some(shop);
            return;
        };
        if !self.dispatch_open() || ctx.compiled.hold {
            shop.active = Some(run);
            self.shop = Some(shop);
            return;
        }
        let Some(seat_run) = self.seat.as_ref().map(|seat| seat.run()) else {
            self.shop = Some(shop);
            return;
        };
        if run.run.session != seat_run.session {
            run.run.session = seat_run.session;
            run.needs_resume = run.plan.has_handle();
        }
        match self.drive_shop(ctx, &mut run) {
            Some(outcome) => self.complete_shop(&mut shop, run.id, outcome),
            None => shop.active = Some(run),
        }
        self.shop = Some(shop);
    }

    /// Drive the run's native action one frame in the slot's frame context.
    /// `Some` is what the run publishes; `None` leaves the run going.
    fn drive_shop(&mut self, ctx: &ScriptCtx<'_>, run: &mut ShopRun) -> Option<ShopOutcome> {
        let retained = self
            .retained
            .get_or_insert_with(|| Arc::new(std::sync::Mutex::new(RetainedMemory::default())));
        let mut retained = retained
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut cx = compiled::frame_context(
            ctx,
            run.run,
            run.revision,
            &mut retained,
            &mut self.native_runtime,
        );
        let mut actions = NativeActions { _private: () };
        let ShopRun {
            plan, needs_resume, ..
        } = run;
        match plan {
            ShopPlan::ById { request, handle } => {
                let request = *request;
                let result = step_shop(
                    &mut actions,
                    handle,
                    needs_resume,
                    |_| Some(request),
                    &mut cx,
                )?;
                Some(ShopOutcome::Bought(
                    result.map_or(0, |receipt| receipt.bought),
                ))
            }
            ShopPlan::Keeper(keeper) => drive_keeper(&mut actions, keeper, needs_resume, &mut cx),
        }
    }
}

impl ShopPlan {
    fn has_handle(&self) -> bool {
        match self {
            Self::ById { handle, .. } => handle.is_some(),
            Self::Keeper(keeper) => keeper.handle.is_some(),
        }
    }
}
