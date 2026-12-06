//! Tier choice for a tiered shop need: the tier the pack already holds, and the
//! walk to the next affordable tier when the current one has no stock or path.

use super::*;
use crate::native::NativeTick;
use api::service_pick::ShopKeeperFacts;
use api::stock::Stock;

/// What one advance-tier walk reads for every candidate tier.
struct TierSearch<'a> {
    need: &'a Need,
    vendor: &'a VendorChoice,
    data: &'a Arc<api::game_data::SelectedGameData>,
    facts: &'a Arc<ShopKeeperFacts>,
    from: WorldTile,
    members: bool,
    budget: i64,
    held_coins: i32,
    unknown_bank: bool,
}

impl ShopRun {
    pub(super) fn owned_tier(&self, need: &Need, stock: &Stock<'_>) -> Option<i32> {
        plan::acceptable_ids(need).find(|&id| plan::present(stock, need, id) >= need.target)
    }

    pub(super) fn wear_after_shop(&self, need: &Need, id: i32) -> Option<i32> {
        (self.tiered
            && need.presence == Presence::Wielded
            && self
                .data
                .as_deref()
                .is_some_and(|data| plan::wieldable_for_need(data, need, id)))
        .then_some(id)
    }

    pub(super) fn advance_tier(
        &mut self,
        request: &AcquireRequest,
        tick: &NativeTick<'_>,
    ) -> TierAdvance {
        if !self.tiered || !self.nearest || !matches!(&request.vendor, VendorChoice::Nearest) {
            return TierAdvance::Exhausted;
        }
        let Some(data) = self.data.as_ref().map(Arc::clone) else {
            return TierAdvance::Undecided;
        };
        let Some(facts) = self.facts.as_ref().map(Arc::clone) else {
            return TierAdvance::Undecided;
        };
        let snapshot = tick.cx.snapshot();
        let stock = snapshot.stock();
        let Some(from) = snapshot.here().map(|here| here.value) else {
            return TierAdvance::Undecided;
        };
        let members = snapshot.world().is_some_and(|world| world.value.members);
        let (held_coins, banked_coins, unknown_bank) = plan::purchase_coins(&stock, request.coins);
        let need = &request.needs[usize::from(self.purchase.need)];
        let search = TierSearch {
            need,
            vendor: &request.vendor,
            data: &data,
            facts: &facts,
            from,
            members,
            budget: i64::from(held_coins).saturating_add(i64::from(banked_coins)),
            held_coins,
            unknown_bank,
        };
        for (index, id) in plan::fetch_ids(need)
            .enumerate()
            .skip(self.candidate_index.saturating_add(1))
        {
            if let Some(advance) = self.try_tier(&search, &stock, index, id) {
                return advance;
            }
        }
        TierAdvance::Exhausted
    }

    /// One candidate tier of an advance. `None` skips it; `Some` ends the walk.
    fn try_tier(
        &mut self,
        search: &TierSearch<'_>,
        stock: &Stock<'_>,
        index: usize,
        id: i32,
    ) -> Option<TierAdvance> {
        if !plan::wieldable_for_need(search.data, search.need, id) {
            return None;
        }
        let units = search
            .need
            .minimum
            .saturating_sub(plan::present(stock, search.need, id))
            .max(0);
        let price =
            plan::minimum_shop_quote(Some(search.data), search.vendor, id, search.members, units)?;
        if price > search.budget {
            return (search.unknown_bank && i64::from(search.held_coins) < price)
                .then_some(TierAdvance::Undecided);
        }
        let eligible = vendor::eligible_indices(
            search.facts,
            search.data,
            id,
            search.members,
            search.from,
            |candidate| {
                keeper_within_budget(
                    search.data,
                    candidate.keeper.keeper_config,
                    id,
                    search.members,
                    units,
                    search.budget,
                )
            },
        );
        let eligible = if self.excluded_shops.is_empty() {
            eligible
        } else {
            vendor::exclude_placements(&eligible, &self.excluded_shops)
        };
        if eligible.is_empty() {
            return None;
        }
        let worn = plan::worn(stock, search.need, id);
        self.purchase.item = id;
        self.purchase.target = search.need.target.saturating_sub(worn).max(0);
        self.purchase.minimum = search.need.minimum.saturating_sub(worn).max(0);
        self.item_name = plan::item_name(Some(search.data), search.need, id);
        self.candidate_index = index;
        self.eligible = Some(eligible);
        self.keeper = None;
        self.keeper_index = None;
        self.target = None;
        self.walk_retry.reset();
        self.alternate_shop = false;
        self.phase = Phase::Select;
        Some(TierAdvance::Advanced)
    }
}
