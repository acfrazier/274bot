//! Turning a purchase receipt into a finished run or a block, with the operator
//! text that explains the block.

use super::buy::{BuyReceipt, PurchaseRefusal};
use super::*;
use crate::native::NativeTick;
use api::shop_facts::{KeeperFact, VendorFact};
use api::stock::Stock;
use std::fmt::Write;

impl ShopRun {
    pub(super) fn bought(
        &mut self,
        request: &AcquireRequest,
        receipt: BuyReceipt,
        tick: &NativeTick<'_>,
    ) -> Result<Option<Outcome>, ActionError> {
        self.bought = self
            .bought
            .checked_add(receipt.bought)
            .ok_or_else(|| ActionError::Failed(Arc::from("observed purchase count exceeds u32")))?;
        let need = &request.needs[usize::from(self.purchase.need)];
        if receipt.held >= self.purchase.minimum || need.kind == NeedKind::Optional {
            return Ok(Some(Outcome::Complete {
                bought: self.bought,
                short: receipt.held < self.purchase.target,
                wear: self.wear_after_shop(need, self.purchase.item),
            }));
        }
        let keeper = self.keeper.expect("buyer retained exact keeper");
        let data = api::game_data::for_revision(tick.cx.revision)
            .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?;
        let fact =
            shop_facts::vendor_by_keeper_config(&data, keeper.keeper_config, self.purchase.item)
                .ok()
                .flatten()
                .ok_or(ActionError::Stale)?;
        let reason = match receipt.refusal.ok_or(ActionError::Stale)? {
            PurchaseRefusal::Coins => self.coin_refusal(&receipt, &fact, tick),
            PurchaseRefusal::Space => BlockReason::NoSpace {
                slots_needed: Stock::incoming_slots(
                    receipt.held,
                    self.purchase.minimum,
                    fact.item.stackable,
                    i32::MAX,
                ),
            },
            PurchaseRefusal::Stock => match self.stock_refusal(keeper, &receipt, &fact, tick)? {
                Some(reason) => reason,
                None => return Ok(None),
            },
        };
        Ok(Some(self.block(request, reason, tick)))
    }

    fn coin_refusal(
        &self,
        receipt: &BuyReceipt,
        fact: &VendorFact<'_>,
        tick: &NativeTick<'_>,
    ) -> BlockReason {
        let stock = tick.cx.snapshot().stock();
        let banked = if stock.banked_origin() == Origin::Session {
            stock.banked(995).unwrap_or(0)
        } else {
            0
        };
        BlockReason::TooFewCoins {
            needed: shop_facts::quote(
                fact.record,
                fact.item,
                self.purchase.minimum.saturating_sub(receipt.held),
                receipt.stock,
            ),
            held: i64::from(stock.held(995).unwrap_or(0)),
            banked: i64::from(banked),
        }
    }

    /// Moves the need to the other eligible shops when the one it was bought
    /// from is out of stock. Returns whether any other shop remained.
    fn rotate_away(&mut self, keeper_id: i32) -> bool {
        let (Some(facts), Some(eligible)) = (&self.facts, &self.eligible) else {
            return false;
        };
        let count = eligible
            .iter()
            .filter(|&&index| facts.rows()[usize::from(index)].keeper.keeper_id != keeper_id)
            .count();
        if count == 0 {
            return false;
        }
        let mut remaining = eligible
            .iter()
            .copied()
            .filter(|&index| facts.rows()[usize::from(index)].keeper.keeper_id != keeper_id);
        self.eligible = Some(
            (0..count)
                .map(|_| remaining.next().expect("counted remaining vendor"))
                .collect(),
        );
        self.keeper = None;
        self.target = None;
        self.phase = Phase::Select;
        true
    }

    /// The reason an out-of-stock purchase leaves behind. `None` means the
    /// need moved to the remaining shops instead of blocking.
    fn stock_refusal(
        &mut self,
        keeper: KeeperFact<'static>,
        receipt: &BuyReceipt,
        fact: &VendorFact<'_>,
        tick: &NativeTick<'_>,
    ) -> Result<Option<BlockReason>, ActionError> {
        vendor::record_vendor(
            &mut self.looked,
            keeper.keeper_id,
            VendorOutcome::OutOfStock,
        );
        if self.rotate_away(keeper.keeper_id) {
            return Ok(None);
        }
        let tick_now = tick.cx.evidence().tick;
        let rate = u64::try_from(fact.item.restock_ticks)
            .ok()
            .filter(|&rate| rate > 0)
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from("shop has no positive restock interval"))
            })?;
        let revisit_due = receipt.restock_at.map_or_else(
            || tick_now.saturating_add(rate),
            |edge| {
                edge.saturating_add(
                    tick_now
                        .saturating_sub(edge)
                        .checked_div(rate)
                        .unwrap_or(0)
                        .saturating_add(1)
                        .saturating_mul(rate),
                )
            },
        );
        Ok(Some(BlockReason::NoStock {
            restock_ticks: fact.item.restock_ticks,
            refused_at_tick: tick_now,
            aligned_to: receipt.restock_at,
            revisit_due,
        }))
    }

    pub(super) fn block(
        &mut self,
        request: &AcquireRequest,
        reason: BlockReason,
        tick: &NativeTick<'_>,
    ) -> Outcome {
        let need = &request.needs[usize::from(self.purchase.need)];
        let stock = tick.cx.snapshot().stock();
        let held = stock.held(self.purchase.item).unwrap_or(0);
        if held >= self.purchase.minimum || need.kind == NeedKind::Optional {
            return Outcome::Complete {
                bought: self.bought,
                short: held < self.purchase.target,
                wear: self.wear_after_shop(need, self.purchase.item),
            };
        }
        let mut looked = plan::looked(&stock, need, self.purchase.item);
        looked.vendors = self.looked.vendors;
        looked.more_vendors = self.looked.more_vendors;
        let line = self.refusal_line(need, &looked, &reason);
        let line = match self.last_walk_failure.as_deref() {
            Some(detail) => format!("{line}; last shop access walk: {detail}"),
            None => line,
        };
        let item = if self.tiered && matches!(&reason, BlockReason::NoVendor) {
            plan::item_name(self.data.as_deref(), need, self.best_item)
        } else {
            Arc::clone(&need.name)
        };
        let message = plan::block_message(
            &item,
            &reason,
            &looked,
            &line,
            std::time::SystemTime::now(),
            tick.cx.evidence().tick,
        );
        Outcome::Blocked(AcquireBlock {
            item,
            need: self.purchase.need,
            reason,
            looked,
            message,
        })
    }

    /// The operator line that goes after the item in a shop block.
    fn refusal_line(&self, need: &Need, looked: &Looked, reason: &BlockReason) -> String {
        match reason {
            BlockReason::NoVendor if self.tiered => format!(
                "best tier {} fails condition: no eligible vendor placement is in the pinned accessible set",
                plan::item_name(self.data.as_deref(), need, self.best_item)
            ),
            BlockReason::NoVendor => "nobody sells it in the pinned eligible set".to_string(),
            BlockReason::TooFewCoins { needed, held, banked } => format!(
                "{} asks {needed} gp for the usable remainder at live stock; you hold {held} gp and the bank holds {banked} gp",
                self.live_keeper_name(),
            ),
            BlockReason::NoSpace { .. } => format!(
                "{} could not add the usable minimum to the pack",
                self.live_keeper_name()
            ),
            BlockReason::NoStock { .. } => format!(
                "{} had none (seen now)",
                self.live_keeper_name()
            ),
            BlockReason::VendorUnreachable | BlockReason::VendorPickUndecided => {
                let names = self.tried_vendor_names(looked);
                if *reason == BlockReason::VendorUnreachable {
                    format!("{names} cannot be reached from here")
                } else {
                    format!("the route to {names} is undecided")
                }
            }
            BlockReason::AuthoredShortage
            | BlockReason::SupplyMissing
            | BlockReason::MissingSkill { .. }
            | BlockReason::MissingQuest { .. }
            | BlockReason::MembersOnlyItem { .. }
            | BlockReason::WildernessDisabled { .. } => {
                unreachable!("shop refusal reason")
            }
        }
    }

    fn live_keeper_name(&self) -> &str {
        self.keeper.expect("live buyer keeper").keeper_name
    }

    /// The keepers this run tried, in the order it tried them, then how many
    /// more it did not name.
    fn tried_vendor_names(&self, looked: &Looked) -> String {
        let mut names = String::new();
        if let Some(facts) = &self.facts {
            for (position, tried) in looked.vendors.iter().flatten().enumerate() {
                if let Some(row) = facts
                    .rows()
                    .iter()
                    .find(|row| row.keeper.keeper_id == tried.keeper_id)
                {
                    if position > 0 {
                        names.push_str(", ");
                    }
                    names.push_str(row.keeper.keeper_name);
                }
            }
        }
        if looked.more_vendors > 0 {
            let _ = write!(names, " and {} more keepers", looked.more_vendors);
        }
        names
    }
}
