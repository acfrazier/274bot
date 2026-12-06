//! Chooses the kit and food a stage needs from the account's supplies.
use super::food_size::food_reserves;
use super::{CompiledSurvival, FoodRoute, StageSurvival, SurvivalNeed};
use crate::combat::risk::{self, Food, RiskInput, UnknownWhy};
use crate::combat::{CompiledKit, FoodReserve};
use crate::native_bank::BankItem;
use crate::quester::compile::CompiledProvisioning;
use api::stock::Stock;
use std::sync::Arc;

/// One stage's planning state. The food candidate is searched at most once.
struct Plan<'a> {
    survival: &'a CompiledSurvival,
    stage: &'a StageSurvival,
    stock: Stock<'a>,
    owner: Option<&'a CompiledProvisioning>,
    food_route: Option<&'a FoodRoute>,
    food_unknown: Option<UnknownWhy>,
    required: Vec<BankItem>,
    food_candidate: Option<Option<(i32, &'a str, i32, i32)>>,
}

impl CompiledSurvival {
    pub fn plan(
        &self,
        stage: usize,
        stock: Stock<'_>,
        input: RiskInput,
        owner: Option<&CompiledProvisioning>,
        food_route: Option<&FoodRoute>,
    ) -> Result<SurvivalNeed, UnknownWhy> {
        let stage = self.stages.get(stage).ok_or(UnknownWhy::MissingFacts)?;
        let mut required = Vec::new();
        for kit in stage.kits.iter() {
            self.add_gear(kit, &mut required, stock, owner)?;
        }
        let mut plan = Plan {
            survival: self,
            stage,
            stock,
            owner,
            food_route,
            food_unknown: self.food_unknown(stock, owner),
            required,
            food_candidate: None,
        };
        let mut best: Option<SurvivalNeed> = None;
        // Prefer an already worn kit when it is as safe as a banked guide kit.
        for choice in std::iter::once(None).chain(self.choices.iter().map(Some)) {
            if choice.is_some_and(|kit| self.worn_kit_unavailable(kit, stock, owner)) {
                continue;
            }
            let need = plan.need_for(choice, input)?;
            // An unread bank cannot invalidate observed food or force a
            // better-kit trip when the carried supplies already meet the bound.
            if choice.is_none() && carried_satisfies(&need, stock) {
                return Ok(need);
            }
            if best.as_ref().is_none_or(|best| prefer_need(&need, best)) {
                best = Some(need);
            }
        }
        best.ok_or(UnknownWhy::MissingFacts)
    }

    /// A worn kit piece the account has none of cannot be the preferred kit.
    fn worn_kit_unavailable(
        &self,
        kit: &CompiledKit,
        stock: Stock<'_>,
        owner: Option<&CompiledProvisioning>,
    ) -> bool {
        kit.worn.iter().any(|&(_, id)| {
            self.gear_allowed(id, stock, owner)
                && matches!(stock.total(id), Some(count) if count <= 0)
        })
    }
}

impl Plan<'_> {
    fn need_for(
        &mut self,
        choice: Option<&Arc<CompiledKit>>,
        input: RiskInput,
    ) -> Result<SurvivalNeed, UnknownWhy> {
        let candidate = self.candidate_input(choice, input)?;
        let no_food = Food {
            item: 0,
            heal: 0,
            count: 0,
        };
        let (mut bound, mut unknown) = supply_score(risk::supply_bound(
            &self.stage.exposures,
            &candidate,
            &self.survival.tables,
            no_food,
        ));
        unknown = unknown.or(self.food_unknown);
        if unknown.is_some() {
            bound = 1.0;
        }
        let food = if bound <= risk::consts::DEATH_BOUND {
            None
        } else {
            self.food_for(&candidate, unknown.is_some())?
        };
        if let Some((item, target)) = &food {
            let (value, why) = self.food_bound(item, *target, &candidate)?;
            unknown = unknown.or(why);
            bound = if unknown.is_some() { 1.0 } else { value };
        }
        let mut gear = self.required.clone();
        if let Some(kit) = choice {
            self.survival
                .add_gear(kit, &mut gear, self.stock, self.owner)?;
        }
        Ok(SurvivalNeed {
            food,
            gear,
            bound,
            unknown,
        })
    }

    /// The risk input with the stage's worn defence, under this choice's kit.
    fn candidate_input(
        &self,
        choice: Option<&Arc<CompiledKit>>,
        input: RiskInput,
    ) -> Result<RiskInput, UnknownWhy> {
        let mut candidate = input;
        candidate.style_def = 0;
        if let Some(kit) = choice {
            candidate.worn_defence = if let Some(owner) = self.owner {
                self.survival.owned_defence(kit, self.stock, owner)?
            } else {
                self.survival.defence(kit)?
            };
        }
        for kit in self.stage.kits.iter() {
            let defence = self.survival.defence(kit)?;
            for (value, forced) in candidate.worn_defence.iter_mut().zip(defence) {
                *value = (*value).min(forced);
            }
        }
        Ok(candidate)
    }

    /// The food kind and count, searched once for the whole plan.
    fn food_for(
        &mut self,
        candidate: &RiskInput,
        unknown: bool,
    ) -> Result<Option<(BankItem, i32)>, UnknownWhy> {
        let (survival, stock, owner) = (self.survival, self.stock, self.owner);
        let pick = *self
            .food_candidate
            .get_or_insert_with(|| survival.food_candidate(stock, unknown, owner));
        survival.food_need(self.stage, candidate, unknown, pick, owner, self.food_route)
    }

    /// The bound with the chosen food counted, and whether that bound is unknown.
    fn food_bound(
        &self,
        item: &BankItem,
        target: i32,
        candidate: &RiskInput,
    ) -> Result<(f64, Option<UnknownWhy>), UnknownWhy> {
        let fact = self
            .survival
            .tables
            .food(item.id)
            .ok_or(UnknownWhy::MissingFacts)?;
        let reserved = FoodReserve::reserved(food_reserves(self.owner), item.id);
        Ok(supply_score(risk::supply_bound(
            &self.stage.exposures,
            candidate,
            &self.survival.tables,
            Food {
                item: item.id,
                heal: u8::try_from(fact.heal).map_err(|_| UnknownWhy::Overflow)?,
                count: FoodReserve::spendable(
                    food_reserves(self.owner),
                    item.id,
                    self.stock
                        .held(item.id)
                        .unwrap_or(0)
                        .saturating_add(self.stock.banked(item.id).unwrap_or(0)),
                )
                .min(target.saturating_sub(reserved))
                .clamp(0, 28) as u8,
            },
        )))
    }
}

/// True when the carried food and gear already meet the bound.
fn carried_satisfies(need: &SurvivalNeed, stock: Stock<'_>) -> bool {
    need.bound <= risk::consts::DEATH_BOUND
        && need.food.as_ref().is_none_or(
            |(item, target)| matches!(stock.held(item.id), Some(held) if held >= *target),
        )
        && need
            .gear
            .iter()
            .all(|item| matches!(stock.carried(item.id), Some(count) if count > 0))
}

/// Admitted needs compare by food quantity; unadmitted ones by bound.
fn prefer_need(need: &SurvivalNeed, best: &SurvivalNeed) -> bool {
    let admitted = need.bound <= risk::consts::DEATH_BOUND;
    let best_admitted = best.bound <= risk::consts::DEATH_BOUND;
    if admitted && best_admitted {
        need.food.as_ref().map_or(0, |(_, qty)| *qty)
            < best.food.as_ref().map_or(0, |(_, qty)| *qty)
    } else {
        need.bound < best.bound
    }
}

fn supply_score(result: Result<risk::odds::DeathBound, UnknownWhy>) -> (f64, Option<UnknownWhy>) {
    match result {
        Ok(bound) => (bound.bound + f64::from(bound.visits) * f64::EPSILON, None),
        Err(why) => (1.0, Some(why)),
    }
}
