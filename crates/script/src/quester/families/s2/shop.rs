//! Shop purchase (`buy`) compiled step.

use super::super::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use super::*;
use crate::acquire::buy::{BuyMachine, BuyRequest, PurchaseRefusal};
use crate::acquire::{
    plan::COINS_ITEM_ID, AcquireVerdict, BankChoice, BankStage, CloseBank, CoinPolicy,
    FetchOptions, Need, NeedKind, Presence, SourceSet, VendorChoice,
};
use crate::native::{WalkBit, WalkOptions};

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ShopArg {
    /// Symbolic shopkeeper NPC config name.
    pub(super) npc: String,
    /// Authored shop approach anchor and its source citation.
    pub(super) anchor: super::super::AnchorArg,
}
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct BuyArgs {
    /// Shopkeeper and approach location.
    pub(super) shop: ShopArg,
    /// Symbolic item config name to buy.
    pub(super) obj: String,
    /// Held target: the final backpack count, not a count to buy, so items
    /// already held are not bought again; must be at least 1.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(super) qty: i32,
    /// Estimated coin budget; used as fallback or reserve floor.
    #[serde(default)]
    pub(super) est_gp: u32,
    /// Optional shop menu choice; currently informational.
    #[serde(default)]
    pub(super) option: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct ShopQuoteFacts {
    pub(super) sell: i32,
    pub(super) delta: i32,
    pub(super) cost: i32,
    pub(super) baseline: i32,
}

impl ShopQuoteFacts {
    fn quote(self, units: i32, stock: i32) -> i64 {
        (0..units.max(0)).fold(0i64, |total, unit| {
            total.saturating_add(api::shop_facts::unit_price_values(
                self.cost,
                self.baseline,
                self.sell,
                self.delta,
                stock.saturating_sub(unit),
            ))
        })
    }
}

pub(in crate::quester::families) fn compile_buy(
    args: BuyArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.qty < 1 || args.shop.anchor.source.trim().is_empty() {
        return Err(CompileError::code("invalid-buy"));
    }
    let npc = cx
        .selected
        .npc_by_config(&args.shop.npc)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(args.shop.npc.as_str()))?;
    let item = item(cx, &args.obj)?;
    let _ = args.option;
    let pricing = api::shop_facts::vendor_by_keeper_config(cx.selected, &args.shop.npc, item.id)
        .ok()
        .flatten()
        .map(|fact| ShopQuoteFacts {
            sell: fact.record.sell,
            delta: fact.record.delta,
            cost: fact.item.cost,
            baseline: fact.item.baseline,
        });
    Ok(Arc::new(BuyPlan {
        tile: anchor(args.shop.anchor.tile),
        npc_id: npc.id,
        npc_name: Arc::from(npc.display.as_deref().unwrap_or(&args.shop.npc)),
        restock: api::shop_facts::restock_for(cx.selected, &args.shop.npc, item.id),
        item,
        qty: args.qty,
        est_gp: args.est_gp,
        pricing,
        bank: cx.bank,
        bank_required: cx.bank_required,
    }))
}
pub(super) struct BuyPlan {
    pub(super) tile: WorldTile,
    pub(super) npc_id: i32,
    pub(super) npc_name: Arc<str>,
    pub(super) item: BankItem,
    pub(super) qty: i32,
    pub(super) restock: api::shop_facts::RestockFact,
    pub(super) est_gp: u32,
    pub(super) pricing: Option<ShopQuoteFacts>,
    pub(super) bank: Option<api::named_banks::NamedBank>,
    pub(super) bank_required: bool,
}
impl StepPlan for BuyPlan {
    fn anchor(&self) -> Option<WorldTile> {
        Some(self.tile)
    }

    fn begin(&self, _cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(BuyRun {
            tile: self.tile,
            request: BuyRequest {
                npc_id: self.npc_id,
                npc_name: Arc::clone(&self.npc_name),
                item_id: self.item.id,
                item_name: Arc::clone(&self.item.name),
                qty: self.qty,
                restock: Some(self.restock.clone()),
            },
            est_gp: self.est_gp,
            pricing: self.pricing,
            bank: self.bank,
            bank_required: self.bank_required,
            coin_fetch: None,
            fetched_pre_walk: false,
            retried_coins: false,
            walk: None,
            recovery: ApproachRecovery::default(),
            buy: None,
        }))
    }
}
pub(super) struct BuyRun {
    pub(super) tile: WorldTile,
    pub(super) request: BuyRequest,
    pub(super) est_gp: u32,
    pub(super) pricing: Option<ShopQuoteFacts>,
    pub(super) bank: Option<api::named_banks::NamedBank>,
    pub(super) bank_required: bool,
    pub(super) coin_fetch: Option<AcquireRun>,
    pub(super) fetched_pre_walk: bool,
    pub(super) retried_coins: bool,
    pub(super) walk: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    pub(super) buy: Option<ActionHandle<BuyMachine>>,
}
impl BuyRun {
    fn coin_need_for_remaining(&self, remaining: i32) -> (i32, i32) {
        if remaining <= 0 {
            return (0, 0);
        }
        let est = i64::from(self.est_gp);
        let (min_coins, reserve_coins) = match self.pricing {
            Some(pricing) if pricing.baseline > 0 => {
                let first = pricing.quote(remaining, pricing.baseline);
                let second = pricing.quote(remaining, pricing.baseline.saturating_sub(remaining));
                (first.max(1), first.saturating_add(second).max(est))
            }
            Some(pricing) => {
                let first = pricing.quote(remaining, remaining.max(1));
                (first.max(est).max(1), first.max(est).max(1))
            }
            None => (est, est),
        };
        let clamp = |value: i64| i32::try_from(value.max(0)).unwrap_or(i32::MAX);
        let min_i32 = clamp(min_coins);
        let reserve_i32 = clamp(reserve_coins).max(min_i32);
        (min_i32, reserve_i32)
    }

    fn start_coin_fetch(
        &mut self,
        min_coins: i32,
        reserve_coins: i32,
        allow_blocked_fallback: bool,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<bool, ActionError> {
        let request = AcquireRequest {
            needs: Arc::from([Need {
                item: COINS_ITEM_ID,
                name: Arc::from("Coins"),
                target: reserve_coins.max(min_coins),
                minimum: min_coins,
                presence: Presence::Held,
                kind: NeedKind::Required,
                sources: SourceSet::PACK | SourceSet::BANK,
                alternatives: Arc::from([]),
                fetch: FetchOptions::default(),
            }]),
            deposit: None,
            bank: BankChoice {
                bank: self.bank,
                explicit: None,
                required: self.bank_required,
            },
            stage: BankStage::Planned,
            partial_ok: false,
            close: CloseBank::Close,
            vendor: VendorChoice::None,
            coins: CoinPolicy::None,
            walk: WalkOptions {
                allow_bank_fetch: WalkBit::Allow,
                ..WalkOptions::default()
            },
            required_after: cx.required_after,
        };
        match crate::acquire::run::plan_current(&request, &cx.tick.cx)? {
            AcquireVerdict::Satisfied => Ok(false),
            AcquireVerdict::Plan(plan) => {
                self.coin_fetch = Some(AcquireRun::new(request, plan, cx.banks, &cx.tick.cx));
                Ok(true)
            }
            AcquireVerdict::Blocked(block) => {
                if allow_blocked_fallback {
                    Ok(false)
                } else {
                    Err(block.action_error())
                }
            }
        }
    }

    /// Advances the approach walk to the shop: `Pending` while it runs, and its failure ends
    /// the step.
    fn poll_walk(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let Some(walk) = self.walk.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        let receipt =
            std::task::ready!(walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state))?;
        self.walk = None;
        std::task::ready!(settle_approach_walk(
            &mut self.recovery,
            receipt,
            &cx.tick.cx,
        ))?;
        Poll::Ready(Ok(()))
    }

    fn poll_coin_fetch(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let Some(coin_fetch) = self.coin_fetch.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        match coin_fetch.poll(cx.tick, OpenGate::Open) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                self.coin_fetch = None;
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(AcquireOutcome::Done(_))) => {
                self.coin_fetch = None;
                if cx.tick.cx.may_continue_this_tick() {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            }
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                self.coin_fetch = None;
                Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                    "unexpected child acquisition during shop coin fetch",
                ))))
            }
        }
    }

    fn prepare_buy(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<Option<StepOutcome>, ActionError>> {
        let (held_item, held_coins) = {
            let snapshot = cx.tick.cx.snapshot();
            let stock = snapshot.stock();
            (
                stock.held(self.request.item_id).unwrap_or(0),
                stock.held(COINS_ITEM_ID).unwrap_or(0),
            )
        };
        let remaining = self.request.qty.saturating_sub(held_item);
        if remaining <= 0 {
            return Poll::Ready(Ok(Some(done(cx))));
        }
        let (min_coins, reserve_coins) = self.coin_need_for_remaining(remaining);
        if min_coins > 0 && held_coins < min_coins && !self.fetched_pre_walk && !self.retried_coins
        {
            self.fetched_pre_walk = true;
            let allow_blocked_fallback = held_coins > 0;
            if self.start_coin_fetch(min_coins, reserve_coins, allow_blocked_fallback, cx)? {
                return Poll::Pending;
            }
        }
        let near = cx
            .tick
            .cx
            .snapshot()
            .local_player()
            .is_some_and(|player| reach::within(player.value.player.network, self.tile, 6));
        if !near {
            self.walk = Some(std::task::ready!(begin_approach_walk(
                &mut self.recovery,
                reach::walk_request(self.tile, 4, None, cx.required_after),
                cx,
            ))?);
            return Poll::Pending;
        }
        self.recovery.reset();
        self.buy = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick
                .actions
                .begin::<BuyMachine>(self.request.clone(), &mut cx.tick.cx)
        ))?);
        if cx.tick.cx.may_continue_this_tick() {
            Poll::Ready(Ok(None))
        } else {
            Poll::Pending
        }
    }

    fn handle_buy_refusal(
        &mut self,
        refusal: PurchaseRefusal,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match refusal {
            PurchaseRefusal::Space => Poll::Ready(Err(ActionError::Blocked(Arc::from(
                "shop purchase refused: not enough inventory space",
            )))),
            PurchaseRefusal::Stock => Poll::Ready(Err(ActionError::Blocked(Arc::from(
                "shop purchase refused: item out of stock",
            )))),
            PurchaseRefusal::Coins => self.retry_coins_after_refusal(cx),
        }
    }

    fn retry_coins_after_refusal(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.buy = None;
        let (held_item, held_coins, banked_coins) = {
            let snapshot = cx.tick.cx.snapshot();
            let stock = snapshot.stock();
            (
                stock.held(self.request.item_id).unwrap_or(0),
                stock.held(COINS_ITEM_ID).unwrap_or(0),
                stock.banked(COINS_ITEM_ID).unwrap_or(0),
            )
        };
        if !self.retried_coins {
            self.retried_coins = true;
            let remaining = self.request.qty.saturating_sub(held_item).max(1);
            let (base_min, base_reserve) = self.coin_need_for_remaining(remaining);
            let min_needed = held_coins.saturating_add(1).max(base_min);
            let reserve = held_coins
                .saturating_mul(2)
                .saturating_add(500)
                .max(base_reserve)
                .max(min_needed);
            if self.start_coin_fetch(min_needed, reserve, false, cx)? {
                return Poll::Pending;
            }
        }
        Poll::Ready(Err(ActionError::Blocked(Arc::from(format!(
            "shop purchase refused: not enough coins (held {held_coins}, banked {banked_coins})"
        )))))
    }
}

impl StepRun for BuyRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        std::task::ready!(self.poll_coin_fetch(cx))?;
        std::task::ready!(self.poll_walk(cx))?;
        if self.buy.is_none() {
            if let Some(outcome) = std::task::ready!(self.prepare_buy(cx))? {
                return Poll::Ready(Ok(outcome));
            }
        }
        let handle = self
            .buy
            .as_ref()
            .expect("purchase begins its handle before polling");
        let receipt = std::task::ready!(cx.tick.actions.poll(handle, &mut cx.tick.cx))?;
        match receipt.refusal {
            Some(refusal) => self.handle_buy_refusal(refusal, cx),
            None => Poll::Ready(Ok(done(cx))),
        }
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(coin_fetch) = self.coin_fetch.as_mut() {
            coin_fetch.cancel(actions);
        }
        self.coin_fetch = None;
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.walk = None;
        self.buy = None;
    }
}
