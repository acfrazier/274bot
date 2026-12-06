//! Shop purchase (`buy`) compiled step.

use super::super::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use super::*;
use crate::acquire::buy::{BuyMachine, BuyRequest, PurchaseRefusal};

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
    /// Estimated coin budget; currently informational.
    #[serde(default)]
    pub(super) est_gp: u32,
    /// Optional shop menu choice; currently informational.
    #[serde(default)]
    pub(super) option: Option<String>,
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
    let _ = (args.est_gp, args.option);
    Ok(Arc::new(BuyPlan {
        tile: anchor(args.shop.anchor.tile),
        npc_id: npc.id,
        npc_name: Arc::from(npc.display.as_deref().unwrap_or(&args.shop.npc)),
        restock: api::shop_facts::restock_for(cx.selected, &args.shop.npc, item.id),
        item,
        qty: args.qty,
    }))
}
pub(super) struct BuyPlan {
    pub(super) tile: WorldTile,
    pub(super) npc_id: i32,
    pub(super) npc_name: Arc<str>,
    pub(super) item: BankItem,
    pub(super) qty: i32,
    pub(super) restock: api::shop_facts::RestockFact,
}
impl StepPlan for BuyPlan {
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
            walk: None,
            recovery: ApproachRecovery::default(),
            buy: None,
        }))
    }
}
pub(super) struct BuyRun {
    pub(super) tile: WorldTile,
    pub(super) request: BuyRequest,
    pub(super) walk: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    pub(super) buy: Option<ActionHandle<BuyMachine>>,
}
impl BuyRun {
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
}

impl StepRun for BuyRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        std::task::ready!(self.poll_walk(cx))?;
        if self.buy.is_none() {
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
            // BuyMachine emits on its first poll: poll it now (TICK-FIX #4,
            // C-BUY-PHASE).
            if !cx.tick.cx.may_continue_this_tick() {
                return Poll::Pending;
            }
        }
        match cx.tick.actions.poll(
            self.buy
                .as_ref()
                .expect("purchase begins its handle before polling"),
            &mut cx.tick.cx,
        ) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(receipt)) if receipt.refusal == Some(PurchaseRefusal::Space) => {
                Poll::Ready(Err(ActionError::Blocked(Arc::from(
                    "shop purchase refused: not enough inventory space",
                ))))
            }
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(done(cx))),
        }
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.walk = None;
        self.buy = None;
    }
}
