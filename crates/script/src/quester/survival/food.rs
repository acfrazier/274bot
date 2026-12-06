//! Chooses the food kind and bite count a stage needs from the bank.
use super::food_size::{estimated_food_count, food_candidate_better, food_reserves};
#[cfg(any(test, feature = "test-hooks"))]
use super::FoodZone;
use super::{CompiledSurvival, FoodRoute, StageSurvival};
use crate::combat::risk::{self, Food, RiskInput, UnknownWhy};
use crate::combat::FoodReserve;
use crate::native_bank::BankItem;
use crate::quester::compile::CompiledProvisioning;
use api::stock::Stock;
use std::sync::Arc;

impl CompiledSurvival {
    pub(super) fn food_candidate(
        &self,
        stock: Stock<'_>,
        unknown: bool,
        owner: Option<&CompiledProvisioning>,
    ) -> Option<(i32, &str, i32, i32)> {
        // Retain one-kind sizing until the shared fight solver replaces it.
        // Only the authored must-have quantity is reserved.
        let held_food = self.held_food_id(stock, owner);
        let mut fallback = None;
        let mut available = None;
        for item in self.tables.selected().items() {
            if !item.stackable && FoodReserve::reserved(food_reserves(owner), item.id) >= 28 {
                continue;
            }
            if !unknown && held_food.is_some_and(|id| id != item.id) {
                continue;
            }
            let Some(fact) = self.tables.food(item.id).filter(|fact| {
                fact.heal > 0
                    && fact.eat_delay_arg == Some(2)
                    && !matches!(fact.message_delay, Some(delay) if delay > 0)
            }) else {
                continue;
            };
            let Some(name) = item.name.as_deref() else {
                continue;
            };
            let candidate = (
                item.id,
                name,
                fact.heal,
                Stock::slots_for(28, item.stackable),
            );
            if fallback.is_none_or(|previous| food_candidate_better(candidate, previous)) {
                fallback = Some(candidate);
            }
            if FoodReserve::spendable(
                food_reserves(owner),
                item.id,
                stock
                    .held(item.id)
                    .unwrap_or(0)
                    .saturating_add(stock.banked(item.id).unwrap_or(0)),
            ) > 0
                && available.is_none_or(|previous| food_candidate_better(candidate, previous))
            {
                available = Some(candidate);
            }
        }
        available.or(fallback)
    }

    /// The first pack food with a spendable reserve, which pins the kind.
    fn held_food_id(&self, stock: Stock<'_>, owner: Option<&CompiledProvisioning>) -> Option<i32> {
        stock
            .pack
            .into_iter()
            .flatten()
            .filter(|row| row.count > 0 && self.tables.food(row.def.id).is_some())
            .filter(|row| {
                FoodReserve::spendable(
                    food_reserves(owner),
                    row.def.id,
                    stock.held(row.def.id).unwrap_or(0),
                ) > 0
            })
            .map(|row| row.def.id)
            .next()
    }

    pub(super) fn food_need(
        &self,
        stage: &StageSurvival,
        input: &RiskInput,
        unknown: bool,
        food: Option<(i32, &str, i32, i32)>,
        owner: Option<&CompiledProvisioning>,
        food_route: Option<&FoodRoute>,
    ) -> Result<Option<(BankItem, i32)>, UnknownWhy> {
        let Some((id, name, heal, _)) = food else {
            return Ok(None);
        };
        let reserved = FoodReserve::reserved(food_reserves(owner), id);
        let maximum = if self
            .tables
            .selected()
            .item_by_id(id)
            .ok_or(UnknownWhy::MissingFacts)?
            .stackable
        {
            28
        } else {
            28 - reserved.min(28) as u8
        };
        if maximum == 0 {
            return Ok(None);
        }
        // A measured route sizes food even when every combat fact is known.
        let count = if unknown || food_route.is_some() {
            estimated_food_count(
                stage.food_exposures(food_route, input.run()),
                &self.tables,
                input,
                stage.food_duration(food_route, input.run()),
                heal,
                owner.map(|owner| owner.path.0.as_ref()),
            )
            .min(maximum)
        } else {
            self.food_count(stage, input, id, heal, maximum)?
                .unwrap_or(maximum)
        };
        #[cfg(any(test, feature = "test-hooks"))]
        log_food_sizing(stage, input, unknown, food_route, count);
        Ok(Some((
            BankItem {
                id,
                name: Arc::from(name),
            },
            reserved.saturating_add(i32::from(count)),
        )))
    }

    pub(super) fn food_unknown(
        &self,
        stock: Stock<'_>,
        owner: Option<&CompiledProvisioning>,
    ) -> Option<UnknownWhy> {
        let mut held = None;
        let mut mixed = false;
        for row in stock.pack.into_iter().flatten() {
            if row.count <= 0
                || FoodReserve::spendable(
                    food_reserves(owner),
                    row.def.id,
                    stock.held(row.def.id).unwrap_or(0),
                ) == 0
            {
                continue;
            }
            let Some(fact) = self.tables.food(row.def.id) else {
                continue;
            };
            if fact.eat_delay_arg != Some(2) || fact.message_delay.is_some_and(|delay| delay > 0) {
                return Some(UnknownWhy::UnsupportedFood);
            }
            mixed |= held.is_some_and(|id| id != row.def.id);
            held = Some(row.def.id);
        }
        mixed.then_some(UnknownWhy::MixedFood)
    }

    fn food_count(
        &self,
        stage: &StageSurvival,
        input: &RiskInput,
        item: i32,
        heal: i32,
        maximum: u8,
    ) -> Result<Option<u8>, UnknownWhy> {
        let heal = u8::try_from(heal).map_err(|_| UnknownWhy::Overflow)?;
        if !self.food_admits(stage, input, item, heal, maximum)? {
            return Ok(None);
        }
        // Extra identical bites cannot alter the picker before the smaller
        // stock is exhausted. The admitted held target is therefore monotone.
        let (mut lo, mut hi) = (1, maximum);
        while lo < hi {
            let middle = lo + (hi - lo) / 2;
            if self.food_admits(stage, input, item, heal, middle)? {
                hi = middle;
            } else {
                lo = middle + 1;
            }
        }
        Ok(Some(lo))
    }

    fn food_admits(
        &self,
        stage: &StageSurvival,
        input: &RiskInput,
        item: i32,
        heal: u8,
        count: u8,
    ) -> Result<bool, UnknownWhy> {
        risk::supply_bound(
            &stage.exposures,
            input,
            &self.tables,
            Food { item, heal, count },
        )
        .map(|bound| bound.admits(risk::consts::DEATH_BOUND))
    }
}

/// Route-measured sizing trace. Test and test-hook builds only.
#[cfg(any(test, feature = "test-hooks"))]
fn log_food_sizing(
    stage: &StageSurvival,
    input: &RiskInput,
    unknown: bool,
    food_route: Option<&FoodRoute>,
    count: u8,
) {
    if api::hostlog::enabled(api::hostlog::Category::BankOp) {
        let branch = if food_route.is_none() && !stage.food_zones.is_empty() {
            "fallback"
        } else if unknown {
            "unknown"
        } else {
            "known"
        };
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food sizing tick={} branch={branch} unknown={unknown} origin={:?} run={} run_ticks={} duration={} count={count} poison={:?}",
            input.tick,
            input.pos,
            input.run(),
            input.run_ticks,
            stage.food_duration(food_route, input.run()),
            input.poison,
        );
        for (index, exposure) in stage.food_exposures(food_route, input.run()).enumerate() {
            let zone = stage.food_zones.iter().find(|zone| zone.exposure == index);
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "quester food term tick={} index={index} npc={} ticks={} walk={:?} run={:?} fallback={:?} max_hit={} attack_interval={}",
                input.tick,
                exposure.ident,
                exposure.ticks,
                route_ticks(zone, food_route, false),
                route_ticks(zone, food_route, true),
                zone.map(|zone| zone.walking_ticks),
                exposure.kind.max_hit,
                exposure.kind.rate,
            );
        }
    }
}

/// Route walk or run ticks for one food zone, when both exist.
#[cfg(any(test, feature = "test-hooks"))]
fn route_ticks(zone: Option<&FoodZone>, food_route: Option<&FoodRoute>, run: bool) -> Option<u16> {
    let (zone, route) = (zone?, food_route?);
    route.ticks(zone.zone, run)
}
