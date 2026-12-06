//! One active shop need, with routing outside the content-timed buyer.

mod outcome;
mod phase;
mod route;
mod tier;

use super::buy::BuyMachine;
use super::vendor;
use super::*;
use crate::native::walk::Walk;
use crate::native::{ActionHandle, NativeActions, WalkRecovery};
use crate::source_pick::ClosestSource;
use api::service_pick::ShopKeeperFacts;
use api::shop_facts::{self, KeeperFact};
use api::snapshot::SnapshotView;

#[derive(Clone, Copy)]
enum Phase {
    Select,
    Walk,
    Buy,
}

#[derive(Clone, Copy)]
enum TierAdvance {
    Advanced,
    Exhausted,
    Undecided,
}

/// What one step of the run asks its caller to do next.
enum Flow {
    /// Fall through to the next step of this tick.
    Next,
    /// Restart the loop without finishing this tick's step.
    Again,
    /// Hand this poll result back to the caller.
    Return(std::task::Poll<Result<Outcome, ActionError>>),
}

#[expect(
    clippy::large_enum_variant,
    reason = "Keep ClosestSource inline to avoid allocating for every shop selection."
)]
#[derive(Default)]
enum Active {
    #[default]
    None,
    Select(ClosestSource),
    Walk(ActionHandle<Walk>),
    /// Boxed: the buy machine is the one large handle, and a shop run holds it
    /// only for the length of one purchase.
    Buy(Box<ActionHandle<BuyMachine>>),
}

pub(super) enum Outcome {
    Complete {
        bought: u32,
        short: bool,
        wear: Option<i32>,
    },
    Blocked(AcquireBlock),
}

pub(super) struct ShopRun {
    purchase: Purchase,
    best_item: i32,
    item_name: Arc<str>,
    candidate_index: usize,
    tiered: bool,
    data: Option<Arc<api::game_data::SelectedGameData>>,
    phase: Phase,
    active: Active,
    facts: Option<Arc<ShopKeeperFacts>>,
    eligible: Option<Arc<[u16]>>,
    keeper: Option<KeeperFact<'static>>,
    keeper_index: Option<u16>,
    target: Option<WorldTile>,
    nearest: bool,
    walk_retry: WalkRecovery,
    alternate_shop: bool,
    excluded_shops: Vec<u16>,
    return_fare: i32,
    route_coin_reserve: i32,
    last_walk_failure: Option<Arc<str>>,
    looked: Looked,
    bought: u32,
}

impl ShopRun {
    pub(in crate::acquire) fn new(
        request: &AcquireRequest,
        purchase: Purchase,
        cx: &crate::native::ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let data = api::game_data::for_revision(cx.revision)
            .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?;
        let snapshot = cx.snapshot();
        let need = &request.needs[usize::from(purchase.need)];
        let tiered = plan::tiered_shop_need(need);
        let candidate_index = plan::fetch_ids(need)
            .position(|id| id == purchase.item)
            .unwrap_or(0);
        let item_name = plan::item_name(Some(&data), need, purchase.item);
        let best_item = purchase.item;
        let looked = plan::looked(&snapshot.stock(), need, purchase.item);
        let mut run = Self {
            purchase,
            best_item,
            item_name,
            candidate_index,
            tiered,
            data: tiered.then(|| Arc::clone(&data)),
            phase: Phase::Buy,
            active: Active::None,
            facts: None,
            eligible: None,
            keeper: None,
            keeper_index: None,
            target: None,
            nearest: false,
            walk_retry: WalkRecovery::default(),
            alternate_shop: false,
            excluded_shops: Vec::new(),
            return_fare: 0,
            route_coin_reserve: 0,
            last_walk_failure: None,
            looked,
            bought: 0,
        };
        match &request.vendor {
            VendorChoice::None => {}
            VendorChoice::Explicit {
                keeper_config,
                anchor,
            } => {
                run.keeper = shop_facts::keepers(&data)
                    .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?
                    .find(|keeper| keeper.keeper_config == keeper_config.as_ref());
                run.target = *anchor;
                if anchor.is_some() {
                    run.phase = Phase::Walk;
                }
            }
            VendorChoice::Nearest => {
                run.attach_nearest(request, cx, &snapshot, &data, need)?;
            }
        }
        Ok(run)
    }

    /// Binds the shop keepers this nearest-vendor run may still walk to.
    fn attach_nearest(
        &mut self,
        request: &AcquireRequest,
        cx: &crate::native::ActionContext<'_>,
        snapshot: &SnapshotView<'_>,
        data: &Arc<api::game_data::SelectedGameData>,
        need: &Need,
    ) -> Result<(), ActionError> {
        let facts = cx.shop_keepers.ok_or_else(|| {
            ActionError::Unavailable(Arc::from("bound shop keeper facts unavailable"))
        })?;
        let from = snapshot
            .here()
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from(
                    "player position unavailable for vendor selection",
                ))
            })?
            .value;
        let members = snapshot.world().is_some_and(|world| world.value.members);
        let stock = snapshot.stock();
        let (held_coins, banked_coins, _) = plan::purchase_coins(&stock, request.coins);
        let budget = i64::from(held_coins).saturating_add(i64::from(banked_coins));
        let units = need
            .minimum
            .saturating_sub(plan::present(&stock, need, self.purchase.item))
            .max(0);
        let tiered = self.tiered;
        let item_id = self.purchase.item;
        self.eligible = Some(vendor::eligible_indices(
            facts,
            data,
            item_id,
            members,
            from,
            |candidate| {
                !tiered
                    || (plan::wieldable_for_need(data, need, item_id)
                        && keeper_within_budget(
                            data,
                            candidate.keeper.keeper_config,
                            item_id,
                            members,
                            units,
                            budget,
                        ))
            },
        ));
        self.facts = Some(Arc::clone(facts));
        self.nearest = true;
        self.phase = Phase::Select;
        Ok(())
    }

    pub(in crate::acquire) fn cancel(&mut self, actions: &mut NativeActions) {
        match std::mem::take(&mut self.active) {
            Active::None => {}
            Active::Select(mut source) => source.cancel(actions),
            Active::Walk(handle) => actions.cancel(handle),
            Active::Buy(handle) => actions.cancel(*handle),
        }
    }
}

/// Whether the keeper's minimum quote for `units` fits inside `budget`.
fn keeper_within_budget(
    data: &api::game_data::SelectedGameData,
    keeper_config: &str,
    item_id: i32,
    members: bool,
    units: i32,
    budget: i64,
) -> bool {
    plan::keeper_minimum_shop_quote(data, keeper_config, item_id, members, units)
        .is_some_and(|price| price <= budget)
}
