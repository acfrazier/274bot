//! Wire format for the `recipes.json` family.

use super::{
    invalid, Harvest, ItemQty, Recipe, RecipeCatalog, RecipeUi, ShopTerms, StationFacts, Windmill,
};
use crate::selected::FactError;
use serde::Deserialize;
use std::collections::HashSet;

pub(super) const SCHEMA: u16 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Family {
    schema: u16,
    facts: Facts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Facts {
    recipes: Vec<Recipe>,
    harvests: Vec<Harvest>,
    #[serde(default)]
    stations: Vec<StationFacts>,
    #[serde(default)]
    windmills: Vec<Windmill>,
    shops: Vec<ShopTerms>,
    free_zones: Vec<u32>,
}

fn check_items(owner: &str, items: &[ItemQty]) -> Result<(), FactError> {
    for entry in items {
        if entry.item <= 0 || entry.count == 0 {
            return Err(invalid(format!(
                "{owner}: item {} x{}",
                entry.item, entry.count
            )));
        }
    }
    Ok(())
}

fn check_chance(owner: &str, chance: Option<(u8, u8)>) -> Result<(), FactError> {
    match chance {
        Some((num, den)) if num == 0 || den == 0 || num > den => {
            Err(invalid(format!("{owner}: chance {num}/{den}")))
        }
        _ => Ok(()),
    }
}

fn check_recipe_ui(id: &str, recipe: &Recipe) -> Result<(), FactError> {
    if recipe.burnt_output.is_some_and(|item| item <= 0) {
        return Err(invalid(format!("{id}: burnt_output out of range")));
    }
    if recipe.menu_item.is_some_and(|item| item <= 0) {
        return Err(invalid(format!("{id}: menu_item out of range")));
    }
    if matches!(recipe.ui, RecipeUi::Choice)
        && recipe
            .choice_label
            .as_deref()
            .is_none_or(|label| label.trim().is_empty())
    {
        return Err(invalid(format!("{id}: choice ui requires choice_label")));
    }
    Ok(())
}

fn check_recipe(recipe: &Recipe) -> Result<(), FactError> {
    let id = &*recipe.id;
    if recipe.outputs.is_empty() {
        return Err(invalid(format!("{id}: no output")));
    }
    if recipe.skill.is_none() && recipe.level != 0 {
        return Err(invalid(format!(
            "{id}: level {} without a skill",
            recipe.level
        )));
    }
    for items in [&recipe.inputs, &recipe.outputs, &recipe.returns] {
        check_items(id, items)?;
    }
    if recipe.tools.iter().any(|tool| *tool <= 0) {
        return Err(invalid(format!("{id}: tool id out of range")));
    }
    if recipe.upkeep.iter().any(|up| up.item <= 0 || up.runs == 0) {
        return Err(invalid(format!(
            "{id}: upkeep item or run count out of range"
        )));
    }
    check_recipe_ui(id, recipe)?;
    check_chance(id, recipe.chance)
}

fn check_harvest(harvest: &Harvest) -> Result<(), FactError> {
    let id = &*harvest.id;
    if harvest.outputs.is_empty() {
        return Err(invalid(format!("{id}: no output")));
    }
    if harvest.locs.is_empty() == harvest.npcs.is_empty() {
        return Err(invalid(format!("{id}: needs exactly one of locs or npcs")));
    }
    check_items(id, &harvest.outputs)?;
    check_chance(id, harvest.chance)
}

fn unique<'a>(what: &str, keys: impl Iterator<Item = &'a str>) -> Result<(), FactError> {
    let mut seen = HashSet::new();
    for key in keys {
        if !seen.insert(key) {
            return Err(invalid(format!("{what} {key} appears twice")));
        }
    }
    Ok(())
}

fn check_order(
    recipes: &[Recipe],
    harvests: &[Harvest],
    shops: &[ShopTerms],
) -> Result<(), FactError> {
    if !recipes.windows(2).all(|pair| pair[0].id < pair[1].id)
        || !harvests.windows(2).all(|pair| pair[0].id < pair[1].id)
        || !shops.windows(2).all(|pair| pair[0].inv < pair[1].inv)
    {
        return Err(invalid("rows are not in id order"));
    }
    Ok(())
}

fn check_station(row: &StationFacts) -> Result<(), FactError> {
    if row.locs.is_empty() || row.locs.iter().any(|id| *id <= 0) {
        return Err(invalid(format!("{:?}: invalid station locs", row.station)));
    }
    Ok(())
}

fn check_windmill(row: &Windmill) -> Result<(), FactError> {
    if row.hopper_locs.is_empty()
        || row.control_locs.is_empty()
        || row.bin_locs.is_empty()
        || row.control_op.trim().is_empty()
        || row.bin_op.trim().is_empty()
    {
        return Err(invalid(format!("{}: incomplete windmill", row.source)));
    }
    Ok(())
}

fn validate_facts(facts: &Facts) -> Result<(), FactError> {
    unique("recipe", facts.recipes.iter().map(|recipe| &*recipe.id))?;
    unique("harvest", facts.harvests.iter().map(|harvest| &*harvest.id))?;
    unique("shop", facts.shops.iter().map(|shop| &*shop.inv))?;
    facts.recipes.iter().try_for_each(check_recipe)?;
    facts.harvests.iter().try_for_each(check_harvest)?;
    facts.stations.iter().try_for_each(check_station)?;
    facts.windmills.iter().try_for_each(check_windmill)?;
    check_order(&facts.recipes, &facts.harvests, &facts.shops)?;
    if !facts
        .stations
        .windows(2)
        .all(|pair| pair[0].station < pair[1].station)
    {
        return Err(invalid("stations are not in station order"));
    }
    if !facts.free_zones.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(invalid("free zones are not ascending"));
    }
    Ok(())
}

pub(super) fn decode(bytes: &[u8]) -> Result<RecipeCatalog, FactError> {
    let family: Family = serde_json::from_slice(bytes)
        .map_err(|error| invalid(format!("recipe family: {error}")))?;
    if family.schema != SCHEMA {
        return Err(FactError::Schema {
            expected: SCHEMA,
            actual: family.schema,
        });
    }
    validate_facts(&family.facts)?;
    let Facts {
        recipes,
        harvests,
        stations,
        windmills,
        shops,
        free_zones,
    } = family.facts;
    RecipeCatalog::from_rows(recipes, harvests, stations, windmills, shops, free_zones)
        .map_err(invalid)
}
