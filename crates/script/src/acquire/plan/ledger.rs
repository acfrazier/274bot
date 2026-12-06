//! Writes the planner's purchase, withdrawal, wear and coin-reserve rows.

use super::counts::purchase_coins;
use super::planner::Planner;
use super::*;

impl Planner<'_> {
    pub(super) fn reserve_coins(&mut self, coins: CoinPolicy) -> Result<(), ActionError> {
        let CoinPolicy::ForPurchase { sources } = coins else {
            return Ok(());
        };
        if self.plan.purchase_count == 0 || !sources.contains(SourceSet::BANK) {
            return Ok(());
        }
        let (held_coins, banked_coins, unknown_bank) = purchase_coins(self.counts, coins);
        if unknown_bank {
            if self.coin_reserve > i64::from(held_coins) {
                self.plan.scan = true;
            }
            return Ok(());
        }
        let target = self
            .coin_reserve
            .min(i64::from(held_coins).saturating_add(i64::from(banked_coins)))
            .min(i64::from(i32::MAX));
        if target > i64::from(held_coins) {
            self.add_withdrawal(
                COINS_ITEM_ID,
                COINS_ITEM_ID,
                &Arc::from("coins"),
                target as i32,
            )?;
        }
        Ok(())
    }

    pub(super) fn add_purchase(&mut self, purchase: Purchase) -> Result<(), ActionError> {
        if self.plan.purchase_count == MAX_MEMO {
            return Err(ActionError::Unavailable(Arc::from(
                "acquisition purchase batch is too large",
            )));
        }
        self.plan.purchases[self.plan.purchase_count] = Some(purchase);
        self.plan.purchase_count += 1;
        Ok(())
    }

    pub(super) fn add_withdrawal(
        &mut self,
        id: i32,
        item: i32,
        name: &Arc<str>,
        target: i32,
    ) -> Result<(), ActionError> {
        if let Some(row) = self.plan.withdrawals[..self.plan.withdrawal_count]
            .iter_mut()
            .flatten()
            .find(|row| row.id == id)
        {
            row.target = row.target.max(target);
            return Ok(());
        }
        if self.plan.withdrawal_count == MAX_MEMO {
            return Err(ActionError::Unavailable(Arc::from(
                "provision withdrawal exceeds the bank batch",
            )));
        }
        // An admitted tier need keeps its primary name while live stock can
        // select another id. Dispatch validates the chosen id and name.
        let name = if id == item {
            Arc::clone(name)
        } else {
            let name = self
                .data
                .and_then(|data| data.item_by_id(id))
                .and_then(|item| item.name.as_deref())
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| {
                    ActionError::Unavailable(Arc::from(format!(
                        "selected cache has no name for acquisition alternative {id}"
                    )))
                })?;
            Arc::from(name)
        };
        self.plan.withdrawals[self.plan.withdrawal_count] = Some(Withdrawal { id, name, target });
        self.plan.withdrawal_count += 1;
        Ok(())
    }

    pub(super) fn add_wear(&mut self, id: i32) -> Result<(), ActionError> {
        if self.plan.wears[..self.plan.wear_count].contains(&Some(id)) {
            return Ok(());
        }
        if self.plan.wear_count == MAX_MEMO {
            return Err(ActionError::Unavailable(Arc::from(
                "acquisition wear batch is too large",
            )));
        }
        self.plan.wears[self.plan.wear_count] = Some(id);
        self.plan.wear_count += 1;
        Ok(())
    }
}
