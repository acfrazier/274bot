//! Pure acquisition decisions over borrowed counts.

use super::*;

mod counts;
mod ids;
mod ledger;
mod messages;
mod planner;
mod quote;
mod require;
mod tier;
mod wield;

pub use counts::Counts;
pub(crate) use counts::{looked, present, purchase_coins, worn, COINS_ITEM_ID};
pub(crate) use ids::{acceptable_ids, fetch_ids, item_name, tiered_shop_need};
pub(crate) use messages::{block_message, rebank_message, session_shortage};
pub use planner::{
    NeedObservation, Planner, SupplyOption, UnmetCause, UnmetNeed, MAX_SUPPLY_OPTIONS,
};
pub(crate) use quote::{keeper_minimum_shop_quote, minimum_shop_quote};
pub(crate) use wield::wieldable_for_need;

pub fn plan(
    request: &AcquireRequest,
    counts: &dyn Counts,
    world: WorldFacts<'_>,
) -> Result<AcquireVerdict, ActionError> {
    if let BankStage::Authored(actions) = &request.stage {
        if let Some(message) = session_shortage(actions, request.partial_ok, counts) {
            return Ok(AcquireVerdict::Blocked(AcquireBlock {
                item: Arc::from(""),
                need: 0,
                reason: BlockReason::AuthoredShortage,
                looked: Looked::default(),
                message,
            }));
        }
        return Ok(AcquireVerdict::Plan(AcquirePlan::authored()));
    }
    let mut planner = Planner::new(counts, world);
    for need in request.needs.iter() {
        planner.require_with_purchase(need, &request.vendor, request.coins, world, None)?;
    }
    Ok(planner.verdict(request.deposit.as_ref()))
}

/// This query never plans work, changes a block, or trusts bank hints.
pub fn resolved(
    block: &AcquireBlock,
    request: &AcquireRequest,
    counts: &dyn Counts,
    world: WorldFacts<'_>,
    now_tick: u64,
) -> bool {
    let Some(need) = request.needs.get(usize::from(block.need)) else {
        return false;
    };
    if need_satisfied_now(need, counts) {
        return true;
    }
    reason_resolved(&block.reason, request, counts, world, now_tick)
}

fn need_satisfied_now(need: &Need, counts: &dyn Counts) -> bool {
    let bank_known =
        counts.banked_origin() == Origin::Session && need.sources.contains(SourceSet::BANK);
    acceptable_ids(need).any(|id| {
        let banked = if bank_known {
            counts.banked(id).unwrap_or(0).max(0)
        } else {
            0
        };
        present(counts, need, id).saturating_add(banked) >= need.minimum
    })
}

fn reason_resolved(
    reason: &BlockReason,
    request: &AcquireRequest,
    counts: &dyn Counts,
    world: WorldFacts<'_>,
    now_tick: u64,
) -> bool {
    match reason {
        BlockReason::TooFewCoins { needed, .. } => {
            let banked = match request.coins {
                CoinPolicy::ForPurchase { sources }
                    if sources.contains(SourceSet::BANK)
                        && counts.banked_origin() == Origin::Session =>
                {
                    counts.banked(COINS_ITEM_ID).unwrap_or(0).max(0)
                }
                _ => 0,
            };
            i64::from(counts.held(COINS_ITEM_ID).unwrap_or(0).max(0)) + i64::from(banked) >= *needed
        }
        BlockReason::NoStock { revisit_due, .. } => now_tick >= *revisit_due,
        BlockReason::NoSpace { slots_needed } => counts
            .free_slots()
            .is_some_and(|free| free >= *slots_needed),
        BlockReason::MissingSkill { skill, need, .. } => {
            dag::SkillLevels::level(&dag::StatLevels(world.stats), skill)
                .is_some_and(|have| have >= *need)
        }
        BlockReason::MissingQuest { quest, .. } => world
            .quests
            .and_then(|q| q.complete(quest))
            .unwrap_or(false),
        BlockReason::MembersOnlyItem { .. } => world.members,
        BlockReason::WildernessDisabled { .. } => world.allow_wilderness,
        _ => false,
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod plan_tests;
