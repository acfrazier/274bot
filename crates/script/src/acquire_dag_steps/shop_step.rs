//! Shop purchasing step of `DagExecutor`, covering both curated vendors and
//! the full 114-shop `RecipeCatalog` table.

use std::sync::Arc;
use std::task::Poll;

use api::game_data::SelectedGameData;
use api::recipes::RecipeCatalog;
use api::snapshot::{SnapshotView, WorldTile};

use super::stations::{self, PlacementQuery, ShopCandidate};
use super::StepOutcome;
use crate::acquire::buy::{BuyMachine, BuyReceipt, BuyRequest, PurchaseRefusal};
use crate::acquire::shop_run::ShopRun;
use crate::acquire::{
    vendor, AcquireRequest, BankChoice, BankStage, CloseBank, FetchOptions, Need, NeedKind,
    OpenGate, Presence, Purchase, SourceSet, VendorChoice,
};
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd, WalkRequest,
};
use crate::quester::prereq::walk::PrereqWalk;

pub(crate) struct DagShopStep {
    item_id: i32,
    item_name: Arc<str>,
    desired: i32,
    curated: Option<Box<(ShopRun, AcquireRequest)>>,
    walk: Option<PrereqWalk>,
    buy: Option<Box<ActionHandle<BuyMachine>>>,
    excluded: Vec<WorldTile>,
    active_tile: Option<WorldTile>,
}

impl DagShopStep {
    pub(crate) fn new(
        request: &AcquireRequest,
        data: &SelectedGameData,
        item_id: i32,
        desired: i32,
        cx: &ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let item_name = data
            .item_by_id(item_id)
            .and_then(|item| item.name.as_deref())
            .map_or_else(|| Arc::from(format!("item_{item_id}")), Arc::from);
        let curated = try_curated_shop_run(request, data, item_id, desired, cx);
        Ok(Self {
            item_id,
            item_name,
            desired,
            curated,
            walk: None,
            buy: None,
            excluded: Vec::new(),
            active_tile: None,
        })
    }

    pub(crate) fn waiting(&self) -> bool {
        self.curated.is_some() || self.walk.is_some() || self.buy.is_some()
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(mut curated) = self.curated.take() {
            curated.0.cancel(actions);
        }
        if let Some(mut walk) = self.walk.take() {
            walk.cancel();
        }
        if let Some(buy) = self.buy.take() {
            actions.cancel(*buy);
        }
    }

    pub(crate) fn poll(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<(StepOutcome, u32), ActionError> {
        if tick.cx.snapshot().stock().held(self.item_id).unwrap_or(0) >= self.desired {
            return Ok((StepOutcome::Done, 0));
        }
        if self.curated.is_some() {
            return self.poll_curated(tick, gate);
        }
        self.poll_catalog_shop(request, data, recipes, tick, gate)
    }

    fn poll_curated(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<(StepOutcome, u32), ActionError> {
        let (run, sub_req) = self.curated.as_mut().expect("curated shop active").as_mut();
        let poll = run.poll(sub_req, tick, gate);
        match poll {
            Poll::Pending => Ok((StepOutcome::Pending, 0)),
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(crate::acquire::shop_run::Outcome::Complete { bought, .. })) => {
                self.curated = None;
                Ok((StepOutcome::Done, bought))
            }
            Poll::Ready(Ok(crate::acquire::shop_run::Outcome::Blocked(_))) => {
                self.curated = None;
                Ok((StepOutcome::Pending, 0))
            }
        }
    }

    fn poll_catalog_shop(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<(StepOutcome, u32), ActionError> {
        if let Some(outcome) = self.poll_walk(tick)? {
            return Ok((outcome, 0));
        }
        if let Some(result) = self.poll_buy(data, recipes, tick)? {
            return Ok(result);
        }
        if gate == OpenGate::Hold || !tick.cx.may_continue_this_tick() {
            return Ok((StepOutcome::Pending, 0));
        }
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok((StepOutcome::Pending, 0));
        };
        let query = PlacementQuery {
            data,
            recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &self.excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let candidates = stations::shop_candidates(&query, self.item_id);
        let Some(chosen) = candidates.first().cloned() else {
            return Err(ActionError::Blocked(Arc::from(format!(
                "no-vendor: no reachable shop stocks {}",
                self.item_name
            ))));
        };
        self.begin_candidate(request, tick, here, chosen)
    }

    fn poll_walk(&mut self, tick: &mut NativeTick<'_>) -> Result<Option<StepOutcome>, ActionError> {
        let Some(mut walk) = self.walk.take() else {
            return Ok(None);
        };
        match walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => {
                self.walk = Some(walk);
                Ok(Some(StepOutcome::Pending))
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(receipt)) => {
                if receipt.end != WalkEnd::Arrived {
                    if let Some(tile) = self.active_tile.take() {
                        self.excluded.push(tile);
                    }
                }
                Ok(None)
            }
        }
    }

    fn poll_buy(
        &mut self,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<(StepOutcome, u32)>, ActionError> {
        let Some(handle) = self.buy.take() else {
            return Ok(None);
        };
        match tick.actions.poll(&*handle, &mut tick.cx) {
            Poll::Pending => {
                self.buy = Some(handle);
                Ok(Some((StepOutcome::Pending, 0)))
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(receipt)) => self.settle_buy(data, recipes, receipt).map(Some),
        }
    }

    fn settle_buy(
        &mut self,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        receipt: BuyReceipt,
    ) -> Result<(StepOutcome, u32), ActionError> {
        if receipt.held >= self.desired {
            return Ok((StepOutcome::Done, receipt.bought));
        }
        match receipt.refusal {
            Some(PurchaseRefusal::Coins) => {
                let remaining = i64::from(self.desired.saturating_sub(receipt.held).max(1));
                let unit = api::recipes::shop_offers(data, recipes, self.item_id)
                    .map(|offer| offer.unit_price.max(1))
                    .min()
                    .unwrap_or(1);
                Ok((
                    StepOutcome::CoinsShort {
                        needed: unit.saturating_mul(remaining),
                    },
                    receipt.bought,
                ))
            }
            Some(PurchaseRefusal::Space) => Err(ActionError::Blocked(Arc::from(format!(
                "no-space: pack lacks room to buy {} x{}",
                self.item_name,
                self.desired.saturating_sub(receipt.held).max(1)
            )))),
            Some(PurchaseRefusal::Stock) | None => {
                if let Some(tile) = self.active_tile.take() {
                    self.excluded.push(tile);
                }
                Ok((StepOutcome::Pending, receipt.bought))
            }
        }
    }

    fn begin_candidate(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        here: WorldTile,
        chosen: ShopCandidate,
    ) -> Result<(StepOutcome, u32), ActionError> {
        self.active_tile = Some(chosen.tile);
        let in_scene = keeper_in_scene(tick.cx.snapshot(), chosen.npc_id, here);
        if !in_scene && stations::tile_dist_sq(here, chosen.tile) > 25 {
            self.walk = Some(PrereqWalk::begin(
                shop_walk_request(request, chosen.tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok((StepOutcome::Pending, 0));
        }
        let handle = tick.actions.begin::<BuyMachine>(
            BuyRequest {
                npc_id: chosen.npc_id,
                npc_name: chosen.npc_name,
                item_id: self.item_id,
                item_name: Arc::clone(&self.item_name),
                qty: self.desired,
                restock: None,
            },
            &mut tick.cx,
        )?;
        self.buy = Some(Box::new(handle));
        Ok((StepOutcome::Pending, 0))
    }
}

fn keeper_in_scene(snapshot: SnapshotView<'_>, npc_id: i32, here: WorldTile) -> bool {
    let Some(npcs) = snapshot.npcs() else {
        return false;
    };
    npcs.value.iter().any(|n| {
        n.r#type == Some(npc_id as usize) && stations::tile_dist_sq(here, n.network) <= 100
    })
}

fn try_curated_shop_run(
    request: &AcquireRequest,
    data: &SelectedGameData,
    item_id: i32,
    desired: i32,
    cx: &ActionContext<'_>,
) -> Option<Box<(ShopRun, AcquireRequest)>> {
    let facts = cx.shop_keepers?;
    api::game_data::for_revision(cx.revision).ok()?;
    let snapshot = cx.snapshot();
    let from = snapshot.here()?.value;
    let members = snapshot.world().is_some_and(|w| w.value.members);
    if vendor::eligible_indices(facts, data, item_id, members, from, |_| true).is_empty() {
        return None;
    }
    let item_name = data
        .item_by_id(item_id)
        .and_then(|item| item.name.as_deref())
        .map_or_else(|| Arc::from(format!("item_{item_id}")), Arc::from);
    let need = Need {
        item: item_id,
        name: item_name,
        target: desired,
        minimum: desired,
        presence: Presence::Held,
        kind: NeedKind::Required,
        sources: SourceSet::PACK | SourceSet::SHOP,
        alternatives: Arc::from([]),
        fetch: FetchOptions::default(),
    };
    let sub_req = AcquireRequest {
        needs: Arc::from([need]),
        deposit: None,
        bank: BankChoice {
            bank: request.bank.bank,
            explicit: request.bank.explicit.clone(),
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::Nearest,
        coins: request.coins,
        walk: request.walk,
        required_after: request.required_after,
    };
    let purchase = Purchase {
        need: 0,
        item: item_id,
        target: desired,
        minimum: desired,
    };
    let run = ShopRun::new(&sub_req, purchase, cx).ok()?;
    Some(Box::new((run, sub_req)))
}

fn shop_walk_request(
    request: &AcquireRequest,
    target: WorldTile,
    tick: &NativeTick<'_>,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius: 4,
        arrival: nav_planner::contract::ArrivalKind::Area,
        options: request.walk,
        required_after: tick.cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::new([]),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
    }
}
